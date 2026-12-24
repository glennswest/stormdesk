//! LOGIN-005: a name with too many wrong passwords in a row is refused for a while.

use std::collections::HashMap;
use std::time::{Duration, Instant};

const FREE: u32 = 5;
const FIRST: Duration = Duration::from_secs(30);
const LONGEST: Duration = Duration::from_secs(15 * 60);
/// Names kept count of. More than this are made up; the ones that waited longest are forgotten.
const NAMES: usize = 1000;

#[derive(Debug)]
struct Failures {
    count: u32,
    last: Instant,
}

impl Failures {
    fn until(&self) -> Option<Instant> {
        let over = self.count.checked_sub(FREE)?;
        let wait = FIRST.saturating_mul(1 << over.min(10)).min(LONGEST);
        Some(self.last + wait)
    }
}

#[derive(Debug, Default)]
pub struct Lockout {
    names: HashMap<String, Failures>,
}

impl Lockout {
    /// How much longer `name` is refused, if it is.
    pub fn wait(&self, name: &str, now: Instant) -> Option<Duration> {
        let until = self.names.get(name)?.until()?;
        until.checked_duration_since(now).filter(|d| !d.is_zero())
    }

    pub fn wrong(&mut self, name: &str, now: Instant) {
        if self.names.len() >= NAMES
            && !self.names.contains_key(name)
            && let Some(oldest) = self
                .names
                .iter()
                .min_by_key(|(_, f)| f.last)
                .map(|(n, _)| n.clone())
        {
            self.names.remove(&oldest);
        }
        let f = self.names.entry(name.to_owned()).or_insert(Failures {
            count: 0,
            last: now,
        });
        f.count = f.count.saturating_add(1);
        f.last = now;
    }

    pub fn right(&mut self, name: &str) {
        self.names.remove(name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// LOGIN-005-a.
    #[test]
    fn login_005_a_five_wrong_passwords() {
        let (mut l, start) = (Lockout::default(), Instant::now());
        let at = |s| start + Duration::from_secs(s);
        for _ in 0..4 {
            l.wrong("ann", start);
        }
        assert_eq!(l.wait("ann", start), None);
        l.wrong("ann", start);
        assert_eq!(l.wait("ann", at(1)), Some(Duration::from_secs(29)));
        assert_eq!(l.wait("ann", at(30)), None);
        assert_eq!(l.wait("zoe", at(1)), None);
        // Each further one doubles it, up to 15 minutes.
        l.wrong("ann", at(30));
        assert_eq!(l.wait("ann", at(30)), Some(Duration::from_secs(60)));
        for _ in 0..40 {
            l.wrong("ann", at(100));
        }
        assert_eq!(l.wait("ann", at(100)), Some(LONGEST));
        l.right("ann");
        l.wrong("ann", at(100));
        assert_eq!(l.wait("ann", at(100)), None);
    }

    #[test]
    fn made_up_names_do_not_fill_the_memory() {
        let (mut l, start) = (Lockout::default(), Instant::now());
        for i in 0..5000 {
            l.wrong(&i.to_string(), start + Duration::from_millis(i));
        }
        assert_eq!(l.names.len(), NAMES);
    }
}
