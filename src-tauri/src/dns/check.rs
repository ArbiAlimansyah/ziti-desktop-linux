//! Check that the names of the services are resolved by the tunnel only.

use std::net::IpAddr;

use serde::Serialize;

#[cfg(target_os = "linux")]
use super::names::wanted;
use super::names::{covers, missing, Domain, Wanted};
use crate::ipc::model::TunnelStatus;

/// Most names looked up in one check.
const MAX_LOOKUPS: usize = 3;

/// Most names listed in one result.
const MAX_LISTED: usize = 5;

/// Longest error text in characters.
#[cfg(target_os = "linux")]
const MAX_ERROR: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DnsState {
    /// The system does not use systemd-resolved, so nothing can be said.
    Unsupported,
    /// No active identity has a service with a host name.
    Idle,
    Ok,
    /// Another DNS server answered for a name of the tunnel.
    Bypassed,
    /// Another interface claims names of the tunnel.
    Contested,
    /// Names of the tunnel are also sent to other DNS servers.
    NotRouted,
    /// The check itself did not work, see `error`.
    Failed,
}

/// An answer that did not come from the tunnel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Bypass {
    pub name: String,
    pub address: String,
    pub interface: String,
}

/// Result for the window. It names at most [`MAX_LISTED`] services and holds no
/// identity data, so a user can send it to the support.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DnsCheck {
    pub state: DnsState,
    pub tunnel_interface: Option<String>,
    pub bypassed: Vec<Bypass>,
    /// Interface of another program that claims names of the tunnel.
    pub contested_by: Option<String>,
    pub not_routed: Vec<String>,
    pub not_routed_count: usize,
    pub checked: Vec<String>,
    /// State of the system service that sets the domains; `None` when unknown.
    pub helper_running: Option<bool>,
    /// Why the check failed; only with [`DnsState::Failed`].
    pub error: Option<String>,
}

impl DnsCheck {
    fn new(state: DnsState) -> Self {
        Self {
            state,
            tunnel_interface: None,
            bypassed: Vec::new(),
            contested_by: None,
            not_routed: Vec::new(),
            not_routed_count: 0,
            checked: Vec::new(),
            helper_running: None,
            error: None,
        }
    }
}

/// What the system reported.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
struct Facts {
    tunnel: Option<i32>,
    domains: Vec<(i32, Domain)>,
    lookups: Vec<(String, Vec<(i32, IpAddr)>)>,
}

/// Pick up to [`MAX_LOOKUPS`] names, spread over the list.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn sample(names: &[String]) -> Vec<String> {
    let count = names.len().min(MAX_LOOKUPS);
    (0..count)
        .map(|i| names[i * names.len() / count].clone())
        .collect()
}

/// Return the interface that gets queries for names of `wanted` although the
/// tunnel routes them: its domain is as long as the one of the tunnel, or it
/// lies below a wildcard.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn rival(tunnel: i32, domains: &[(i32, Domain)], wanted: &Wanted) -> Option<i32> {
    let (own, others): (Vec<_>, Vec<_>) = domains.iter().partition(|(link, _)| *link == tunnel);
    let wildcards = wanted.wildcards.iter().map(|w| (w, true));
    let exact = wanted.exact.iter().map(|e| (e, false));
    wildcards.chain(exact).find_map(|(name, is_wildcard)| {
        let depth = own
            .iter()
            .filter(|(_, (d, _))| covers(d, name))
            .map(|(_, (d, _))| d.len())
            .max()?;
        others
            .iter()
            .find(|(_, (d, _))| {
                (covers(d, name) && d.len() >= depth) || (is_wildcard && covers(name, d))
            })
            .map(|(link, _)| *link)
    })
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn judge(wanted: &Wanted, facts: Facts, link_name: impl Fn(i32) -> String) -> DnsCheck {
    if wanted.is_empty() {
        return DnsCheck::new(DnsState::Idle);
    }
    let names = wanted.all();
    let Some(tunnel) = facts.tunnel else {
        // The DNS server of the tunnel is not registered at all.
        return DnsCheck {
            not_routed: names.iter().take(MAX_LISTED).cloned().collect(),
            not_routed_count: names.len(),
            ..DnsCheck::new(DnsState::NotRouted)
        };
    };
    let bypassed: Vec<Bypass> = facts
        .lookups
        .iter()
        .filter_map(|(name, answers)| {
            let (link, address) = answers.iter().find(|(link, _)| *link != tunnel)?;
            Some(Bypass {
                name: name.clone(),
                address: address.to_string(),
                interface: link_name(*link),
            })
        })
        .collect();
    let present: Vec<Domain> = facts
        .domains
        .iter()
        .filter(|(link, _)| *link == tunnel)
        .map(|(_, domain)| domain.clone())
        .collect();
    let not_routed = missing(&present, &names);
    let contested_by = rival(tunnel, &facts.domains, wanted).map(&link_name);
    let state = if !bypassed.is_empty() {
        DnsState::Bypassed
    } else if contested_by.is_some() {
        DnsState::Contested
    } else if !not_routed.is_empty() {
        DnsState::NotRouted
    } else {
        DnsState::Ok
    };
    DnsCheck {
        tunnel_interface: Some(link_name(tunnel)),
        bypassed,
        contested_by,
        not_routed_count: not_routed.len(),
        not_routed: not_routed.into_iter().take(MAX_LISTED).cloned().collect(),
        checked: facts.lookups.into_iter().map(|(name, _)| name).collect(),
        ..DnsCheck::new(state)
    }
}

/// Turn the facts of the system into the result. `None` means that
/// systemd-resolved does not run. An error is not the same: it must not look
/// like a system on which nothing has to be checked.
#[cfg(target_os = "linux")]
fn report(
    wanted: &Wanted,
    gathered: zbus::Result<Option<(Facts, Option<bool>)>>,
    link_name: impl Fn(i32) -> String,
) -> DnsCheck {
    match gathered {
        Ok(Some((facts, helper_running))) => DnsCheck {
            helper_running,
            ..judge(wanted, facts, link_name)
        },
        Ok(None) => DnsCheck::new(DnsState::Unsupported),
        Err(e) => DnsCheck {
            error: Some(e.to_string().chars().take(MAX_ERROR).collect()),
            ..DnsCheck::new(DnsState::Failed)
        },
    }
}

/// Unit of the system service that sets the domains.
#[cfg(target_os = "linux")]
const HELPER_UNIT: &str = "ziti-desktop-helper.service";

/// Ask systemd-resolved about the names in `status`.
#[cfg(target_os = "linux")]
pub fn run(status: &TunnelStatus) -> DnsCheck {
    use super::resolved::{link_name, Resolved};

    let wanted = wanted(status);
    let gather = || -> zbus::Result<Option<(Facts, Option<bool>)>> {
        let resolved = Resolved::connect()?;
        // Asked first: the calls below would start a stopped systemd-resolved.
        if !resolved.is_running()? {
            return Ok(None);
        }
        let server = status
            .ip_info
            .as_ref()
            .and_then(|i| i.dns.as_deref())
            .and_then(|dns| dns.parse().ok());
        let tunnel = match server {
            Some(server) => resolved.link_of(server)?,
            None => None,
        };
        let domains = resolved.domains()?;
        let names = match (wanted.is_empty(), tunnel) {
            (false, Some(_)) => sample(&wanted.exact),
            _ => Vec::new(),
        };
        let lookups = names
            .into_iter()
            .map(|name| {
                // A name without an answer proves nothing about the route.
                let answers = resolved.resolve(&name).unwrap_or_default();
                (name, answers)
            })
            .collect();
        let facts = Facts {
            tunnel,
            domains,
            lookups,
        };
        Ok(Some((facts, resolved.unit_active(HELPER_UNIT))))
    };
    report(&wanted, gather(), link_name)
}

#[cfg(not(target_os = "linux"))]
pub fn run(_status: &TunnelStatus) -> DnsCheck {
    DnsCheck::new(DnsState::Unsupported)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TUNNEL: i32 = 4;
    const WIFI: i32 = 3;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|n| n.to_string()).collect()
    }

    fn wanted() -> Wanted {
        Wanted {
            wildcards: names(&["stg.corp.test"]),
            exact: names(&["app.corp.test"]),
            left_out: Vec::new(),
        }
    }

    fn domain(link: i32, name: &str) -> (i32, Domain) {
        (link, (name.to_string(), true))
    }

    fn check(domains: Vec<(i32, Domain)>, answers: &[(i32, &str)]) -> DnsCheck {
        let answers = answers
            .iter()
            .map(|(link, a)| (*link, a.parse().unwrap()))
            .collect();
        judge(
            &wanted(),
            Facts {
                tunnel: Some(TUNNEL),
                domains,
                lookups: vec![("app.corp.test".into(), answers)],
            },
            |link| format!("if{link}"),
        )
    }

    fn routed() -> Vec<(i32, Domain)> {
        vec![
            domain(TUNNEL, "app.corp.test"),
            domain(TUNNEL, "stg.corp.test"),
        ]
    }

    #[test]
    fn answers_of_the_tunnel_alone_are_fine() {
        let result = check(routed(), &[(TUNNEL, "100.64.0.5")]);
        assert_eq!(result.state, DnsState::Ok);
        assert_eq!(result.tunnel_interface.as_deref(), Some("if4"));
        assert_eq!(result.checked, names(&["app.corp.test"]));
    }

    #[test]
    fn a_nat64_address_next_to_the_tunnel_address_is_a_bypass() {
        let result = check(
            Vec::new(),
            &[(TUNNEL, "100.64.0.5"), (WIFI, "64:ff9b::cb00:710a")],
        );
        assert_eq!(result.state, DnsState::Bypassed);
        assert_eq!(
            result.bypassed,
            vec![Bypass {
                name: "app.corp.test".into(),
                address: "64:ff9b::cb00:710a".into(),
                interface: "if3".into()
            }]
        );
        assert_eq!(result.not_routed_count, 2);
    }

    #[test]
    fn missing_domains_are_reported_before_an_address_leaks() {
        let result = check(Vec::new(), &[(TUNNEL, "100.64.0.5")]);
        assert_eq!(result.state, DnsState::NotRouted);
        assert_eq!(
            result.not_routed,
            names(&["stg.corp.test", "app.corp.test"])
        );
    }

    #[test]
    fn a_name_without_an_answer_is_no_bypass() {
        assert_eq!(check(routed(), &[]).state, DnsState::Ok);
    }

    #[test]
    fn an_equal_or_deeper_domain_of_another_interface_contests() {
        for rival in ["stg.corp.test", "db.stg.corp.test", "app.corp.test"] {
            let mut domains = routed();
            domains.push(domain(WIFI, rival));
            let result = check(domains, &[]);
            assert_eq!(result.state, DnsState::Contested, "{rival}");
            assert_eq!(result.contested_by.as_deref(), Some("if3"));
        }
    }

    #[test]
    fn other_domains_of_another_interface_do_not_contest() {
        // Below an exact name the tunnel has nothing to say.
        for other in ["corp.test", ".", "x.app.corp.test"] {
            let mut domains = routed();
            domains.push(domain(WIFI, other));
            assert_eq!(check(domains, &[]).state, DnsState::Ok, "{other}");
        }
    }

    #[test]
    fn a_tunnel_without_a_registered_dns_server_routes_nothing() {
        let facts = Facts {
            tunnel: None,
            domains: Vec::new(),
            lookups: Vec::new(),
        };
        let result = judge(&wanted(), facts, |_| String::new());
        assert_eq!(result.state, DnsState::NotRouted);
        assert_eq!(result.not_routed_count, 2);
    }

    #[test]
    fn names_above_the_limit_are_reported() {
        let mut wanted = wanted();
        wanted.left_out = names(&["late.test"]);
        let facts = Facts {
            tunnel: Some(TUNNEL),
            domains: routed(),
            lookups: Vec::new(),
        };
        let result = judge(&wanted, facts, |_| String::new());
        assert_eq!(result.state, DnsState::NotRouted);
        assert_eq!(result.not_routed, names(&["late.test"]));
    }

    #[test]
    fn nothing_to_route_is_idle() {
        let facts = Facts {
            tunnel: Some(TUNNEL),
            domains: Vec::new(),
            lookups: Vec::new(),
        };
        assert_eq!(
            judge(&Wanted::default(), facts, |_| String::new()).state,
            DnsState::Idle
        );
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn an_error_is_not_reported_as_a_system_without_the_service() {
        let name = |link| format!("if{link}");
        let result = report(&wanted(), Err(zbus::Error::InvalidReply), name);
        assert_eq!(result.state, DnsState::Failed);
        assert!(result.error.as_deref().is_some_and(|e| !e.is_empty()));
        assert_eq!(serde_json::to_value(&result).unwrap()["state"], "failed");

        let result = report(&wanted(), Ok(None), name);
        assert_eq!(result.state, DnsState::Unsupported);
        assert_eq!(result.error, None);
    }

    #[test]
    fn samples_are_spread_and_bounded() {
        assert!(sample(&[]).is_empty());
        assert_eq!(sample(&names(&["a", "b"])), names(&["a", "b"]));
        assert_eq!(
            sample(&names(&["a", "b", "c", "d", "e", "f"])),
            names(&["a", "c", "e"])
        );
    }

    #[test]
    fn the_result_uses_the_names_of_the_window() {
        let json = serde_json::to_value(check(Vec::new(), &[(WIFI, "203.0.113.10")])).unwrap();
        assert_eq!(json["state"], "bypassed");
        assert_eq!(json["notRoutedCount"], 2);
        assert_eq!(json["bypassed"][0]["interface"], "if3");
        assert!(json["helperRunning"].is_null());
        assert!(json["error"].is_null());
    }
}
