//! From the services of the tunnel to the routing domains of its interface.

use std::collections::BTreeSet;
use std::net::IpAddr;

use crate::ipc::model::TunnelStatus;

/// Most domains of one interface: systemd 249 to 257 accept 256. A few stay
/// free for domains that others set.
pub const MAX_DOMAINS: usize = 240;

/// One domain of an interface, as systemd-resolved reports it. A routing-only
/// domain (`~name`) selects the interface for a query; a search domain is also
/// appended to short names.
pub type Domain = (String, bool);

/// Names of the services of all active identities, lower case and without the
/// leading `*.`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Wanted {
    /// Parents of the wildcards: the tunnel answers for every name below.
    pub wildcards: Vec<String>,
    /// Exact names: the tunnel answers only for the name itself.
    pub exact: Vec<String>,
    /// Names above [`MAX_DOMAINS`] that get no domain.
    pub left_out: Vec<String>,
}

impl Wanted {
    /// The names that become routing domains.
    pub fn domains(&self) -> Vec<String> {
        [&self.wildcards[..], &self.exact[..]].concat()
    }

    /// All names, also the ones above the limit.
    pub fn all(&self) -> Vec<String> {
        [&self.wildcards[..], &self.exact[..], &self.left_out[..]].concat()
    }

    pub fn is_empty(&self) -> bool {
        self.wildcards.is_empty() && self.exact.is_empty()
    }

    /// Return true when the tunnel answers for `name` itself.
    pub fn answers(&self, name: &str) -> bool {
        self.wildcards.iter().any(|w| covers(w, name))
            || self.exact.iter().chain(&self.left_out).any(|e| e == name)
    }
}

/// Return true when a query for `name` is routed by `domain`. The root domain
/// matches everything, but other interfaces can hold it too, so it does not
/// keep a name on one interface.
pub fn covers(domain: &str, name: &str) -> bool {
    !domain.is_empty()
        && name
            .strip_suffix(domain)
            .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
}

/// Lower-case a host name without its final dot, or `None` for an IP address
/// or text that is no DNS name.
fn clean(name: &str) -> Option<String> {
    let name = name.trim().trim_end_matches('.').to_ascii_lowercase();
    let label_ok = |l: &str| {
        (1..=63).contains(&l.len())
            && l.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    (name.len() <= 253 && name.split('.').all(label_ok) && name.parse::<IpAddr>().is_err())
        .then_some(name)
}

/// Return the names of the services of `status`.
///
/// A name below a wildcard keeps a domain of its own: another interface with a
/// deeper domain than the wildcard would otherwise take it. Only above the
/// limit these names go first.
pub fn wanted(status: &TunnelStatus) -> Wanted {
    let mut wildcards = BTreeSet::new();
    let mut exact = BTreeSet::new();
    let hosts = status
        .identities
        .iter()
        .filter(|i| i.active)
        .flat_map(|i| &i.services)
        .flat_map(|s| &s.addresses)
        .filter_map(|a| a.host_name.as_deref());
    for host in hosts {
        match host.trim().strip_prefix("*.") {
            Some(parent) => wildcards.extend(clean(parent)),
            None => exact.extend(clean(host)),
        }
    }
    exact.retain(|name| !wildcards.contains(name));
    let mut wanted = Wanted {
        wildcards: by_depth(wildcards),
        exact: by_depth(exact),
        left_out: Vec::new(),
    };
    if wanted.wildcards.len() + wanted.exact.len() > MAX_DOMAINS {
        let wildcards = without_covered(&wanted.wildcards, &[]);
        wanted.exact = without_covered(&wanted.exact, &wildcards);
        wanted.wildcards = wildcards;
        let free = MAX_DOMAINS.saturating_sub(wanted.wildcards.len());
        let split = free.min(wanted.exact.len());
        wanted.left_out = wanted.exact.split_off(split);
        let split = MAX_DOMAINS.min(wanted.wildcards.len());
        // Left-out wildcards would need every name below, so they come first.
        wanted
            .left_out
            .splice(0..0, wanted.wildcards.split_off(split));
    }
    wanted
}

/// Sort by the number of labels, so a parent stands before its children.
fn by_depth(names: BTreeSet<String>) -> Vec<String> {
    let mut names: Vec<String> = names.into_iter().collect();
    names.sort_by_key(|n| n.matches('.').count());
    names
}

/// Return the names that lie below no other name of the list or of `above`.
fn without_covered(names: &[String], above: &[String]) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    for name in names {
        if !above.iter().chain(&kept).any(|d| covers(d, name)) {
            kept.push(name.clone());
        }
    }
    kept
}

/// Names of `wanted` that no domain of the interface routes.
pub fn missing<'a>(present: &[Domain], wanted: &'a [String]) -> Vec<&'a String> {
    wanted
        .iter()
        .filter(|w| !present.iter().any(|(d, _)| covers(d, w)))
        .collect()
}

/// Return the new domain list of the interface, or `None` when nothing has to
/// change. `ours` are the domains set by an earlier call; the ones that are not
/// wanted any more go away. Domains set by others always stay.
pub fn plan(present: &[Domain], ours: &[String], wanted: &[String]) -> Option<Vec<Domain>> {
    let foreign: Vec<Domain> = present
        .iter()
        .filter(|(d, route_only)| !(*route_only && ours.contains(d)))
        .cloned()
        .collect();
    let mut target = foreign.clone();
    target.extend(
        missing(&foreign, wanted)
            .into_iter()
            .map(|w| (w.clone(), true)),
    );
    let as_set = |list: &[Domain]| list.iter().cloned().collect::<BTreeSet<Domain>>();
    (as_set(&target) != as_set(present)).then_some(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(json: &str) -> TunnelStatus {
        serde_json::from_str(json).unwrap()
    }

    fn with_hosts(hosts: &[&str]) -> TunnelStatus {
        let addresses: Vec<String> = hosts
            .iter()
            .map(|h| format!(r#"{{"HostName":"{h}"}}"#))
            .collect();
        status(&format!(
            r#"{{"Identities":[{{"Active":true,"Services":[{{"Addresses":[{}]}}]}}]}}"#,
            addresses.join(",")
        ))
    }

    fn route(names: &[&str]) -> Vec<Domain> {
        names.iter().map(|n| (n.to_string(), true)).collect()
    }

    fn strings(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    #[test]
    fn a_domain_covers_itself_and_the_names_below() {
        assert!(covers("corp.test", "corp.test"));
        assert!(covers("corp.test", "a.b.corp.test"));
        assert!(!covers("corp.test", "notcorp.test"));
        assert!(!covers("a.corp.test", "corp.test"));
        assert!(!covers("", "corp.test"));
    }

    #[test]
    fn wildcards_come_first_and_names_below_keep_their_own_domain() {
        let wanted = wanted(&with_hosts(&[
            "db.stg.corp.test",
            "*.stg.corp.test",
            "stg.corp.test",
            "WWW.Corp.Test.",
            "*.eu.stg.corp.test",
        ]));
        assert_eq!(
            wanted.wildcards,
            strings(&["stg.corp.test", "eu.stg.corp.test"])
        );
        assert_eq!(
            wanted.exact,
            strings(&["www.corp.test", "db.stg.corp.test"])
        );
        assert!(wanted.left_out.is_empty());
    }

    #[test]
    fn the_tunnel_answers_below_wildcards_but_not_below_exact_names() {
        let wanted = wanted(&with_hosts(&["*.stg.corp.test", "news.corp.test"]));
        assert!(wanted.answers("a.b.stg.corp.test"));
        assert!(wanted.answers("news.corp.test"));
        assert!(!wanted.answers("www.news.corp.test"));
        assert!(!wanted.answers("corp.test"));
    }

    #[test]
    fn single_label_wildcards_are_kept() {
        assert_eq!(
            wanted(&with_hosts(&["*.ziti"])).domains(),
            strings(&["ziti"])
        );
    }

    #[test]
    fn addresses_and_broken_names_are_ignored() {
        let hosts = [
            "10.0.0.1",
            "*.10.0.0.1",
            "",
            "*.",
            "a..b",
            "bad name.test",
            "x/../../etc",
            "fd00::1",
        ];
        assert!(wanted(&with_hosts(&hosts)).is_empty());
        let long = format!("{}.test", "a".repeat(64));
        assert!(wanted(&with_hosts(&[&long])).is_empty());
    }

    #[test]
    fn inactive_identities_do_not_count() {
        let status = status(
            r#"{"Identities":[{"Active":false,"Services":[{"Addresses":[{"HostName":"a.test"}]}]}]}"#,
        );
        assert_eq!(wanted(&status), Wanted::default());
    }

    #[test]
    fn above_the_limit_covered_names_go_first_and_the_rest_is_reported() {
        let mut hosts: Vec<String> = (0..300).map(|i| format!("h{i:03}.test")).collect();
        hosts.extend((0..50).map(|i| format!("h{i}.zz.corp.test")));
        hosts.push("*.zz.corp.test".into());
        let refs: Vec<&str> = hosts.iter().map(String::as_str).collect();
        let wanted = wanted(&with_hosts(&refs));
        assert_eq!(wanted.domains().len(), MAX_DOMAINS);
        assert_eq!(wanted.domains()[0], "zz.corp.test");
        assert_eq!(wanted.left_out.len(), 301 - MAX_DOMAINS);
        assert_eq!(wanted.all().len(), 301);
        assert!(wanted.answers(&wanted.left_out[0]));
    }

    #[test]
    fn too_many_wildcards_are_reported_as_well() {
        let hosts: Vec<String> = (0..250).map(|i| format!("*.w{i:03}.test")).collect();
        let refs: Vec<&str> = hosts.iter().map(String::as_str).collect();
        let wanted = wanted(&with_hosts(&refs));
        assert_eq!(wanted.domains().len(), MAX_DOMAINS);
        assert_eq!(wanted.left_out.len(), 10);
    }

    #[test]
    fn first_run_sets_all_names() {
        assert_eq!(
            plan(&[], &[], &strings(&["a.test", "b.test"])),
            Some(route(&["a.test", "b.test"]))
        );
    }

    #[test]
    fn no_change_means_no_call() {
        let ours = strings(&["a.test"]);
        assert_eq!(plan(&route(&["a.test"]), &ours, &ours), None);
        assert_eq!(plan(&[], &[], &[]), None);
    }

    #[test]
    fn a_wiped_interface_is_filled_again() {
        let ours = strings(&["a.test"]);
        assert_eq!(plan(&[], &ours, &ours), Some(route(&["a.test"])));
    }

    #[test]
    fn removed_services_go_away_and_foreign_domains_stay() {
        let present = vec![
            ("corp.test".to_string(), false),
            ("a.test".to_string(), true),
            ("b.test".to_string(), true),
        ];
        assert_eq!(
            plan(
                &present,
                &strings(&["a.test", "b.test"]),
                &strings(&["b.test"])
            ),
            Some(vec![
                ("corp.test".to_string(), false),
                ("b.test".to_string(), true)
            ])
        );
        assert_eq!(
            plan(&present, &strings(&["a.test", "b.test"]), &[]),
            Some(vec![("corp.test".to_string(), false)])
        );
    }

    #[test]
    fn a_tunnel_that_routes_its_names_itself_is_left_alone() {
        let present = route(&["a.test", "b.test"]);
        assert_eq!(plan(&present, &[], &strings(&["a.test", "b.test"])), None);
        // A broader domain set by someone else is enough.
        assert_eq!(
            plan(&route(&["corp.test"]), &[], &strings(&["x.corp.test"])),
            None
        );
    }

    #[test]
    fn the_root_domain_is_kept_but_is_not_enough() {
        assert_eq!(
            plan(&route(&["."]), &[], &strings(&["a.test"])),
            Some(route(&[".", "a.test"]))
        );
    }
}
