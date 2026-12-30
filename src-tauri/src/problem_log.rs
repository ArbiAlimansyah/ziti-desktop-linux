//! Failures that no window shows. Each goes to stderr, which lands in the
//! journal of the user, and the newest one into the support report.

use std::io::Write;
use std::sync::{Mutex, MutexGuard};
use std::time::SystemTime;

/// The newest failure of one task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub since: SystemTime,
    pub text: String,
    /// The task did not work again since then.
    pub lasts: bool,
}

/// Failures of one task that is tried again and again. A repeated failure is
/// printed only when its text changes. Texts must not carry tokens, codes or
/// replies of the daemon.
#[derive(Default)]
pub struct ProblemLog(Mutex<Option<Problem>>);

impl ProblemLog {
    pub const fn new() -> Self {
        Self(Mutex::new(None))
    }

    fn lock(&self) -> MutexGuard<'_, Option<Problem>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Note a failure and return true when it is a new one.
    pub fn failed(&self, text: String) -> bool {
        let mut problem = self.lock();
        if problem.as_ref().is_some_and(|p| p.lasts && p.text == text) {
            return false;
        }
        // Not eprintln!, which ends the app when stderr is closed.
        let _ = writeln!(std::io::stderr(), "{text}");
        *problem = Some(Problem {
            since: SystemTime::now(),
            text,
            lasts: true,
        });
        true
    }

    /// Note that the task works.
    pub fn works(&self) {
        if let Some(problem) = self.lock().as_mut() {
            problem.lasts = false;
        }
    }

    pub fn last(&self) -> Option<Problem> {
        self.lock().clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_is_printed_once_until_it_changes_or_ends() {
        let log = ProblemLog::new();
        assert!(log.failed("no socket".into()));
        assert!(!log.failed("no socket".into()));
        assert!(log.failed("refused".into()));
        log.works();
        assert!(log.failed("refused".into()));
    }

    #[test]
    fn the_last_failure_stays_known_after_it_ended() {
        let log = ProblemLog::new();
        log.works();
        assert_eq!(log.last(), None);
        log.failed("no socket".into());
        assert!(log.last().unwrap().lasts);
        log.works();
        let last = log.last().unwrap();
        assert_eq!((last.text.as_str(), last.lasts), ("no socket", false));
    }
}
