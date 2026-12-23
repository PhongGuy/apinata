//! The live users of a staged load run, and the starts owed at the user cap.
#![cfg_attr(not(test), allow(dead_code))] // first called in Task 6

/// Live users in start order, whether each is retiring, and the starts owed at the cap.
pub(crate) struct Roster<K> {
    cap: usize,
    live: Vec<(K, bool)>,
    owed: usize,
}

impl<K: Copy + Eq> Roster<K> {
    /// An empty roster that never holds more than `cap` live users.
    pub(crate) fn new(cap: usize) -> Roster<K> {
        Roster {
            cap,
            live: Vec::new(),
            owed: 0,
        }
    }

    /// Spawns a user below the cap; at the cap the start is owed until a user exits.
    pub(crate) fn start(&mut self, spawn: impl FnOnce() -> K) {
        if self.live.len() < self.cap {
            self.live.push((spawn(), false));
        } else {
            self.owed += 1;
        }
    }

    /// Cancels an owed start first, else marks the newest user not yet retiring and returns it.
    pub(crate) fn retire(&mut self) -> Option<K> {
        if self.owed > 0 {
            self.owed -= 1;
            return None;
        }
        let user = self
            .live
            .iter_mut()
            .rev()
            .find(|(_, retiring)| !*retiring)?;
        user.1 = true;
        Some(user.0)
    }

    /// Drops a user that has finished.
    pub(crate) fn exited(&mut self, key: K) {
        self.live.retain(|(k, _)| *k != key);
    }

    /// Spawns owed starts while there is room under the cap.
    pub(crate) fn refill(&mut self, mut spawn: impl FnMut() -> K) {
        while self.owed > 0 && self.live.len() < self.cap {
            self.owed -= 1;
            self.live.push((spawn(), false));
        }
    }

    /// Forgets every owed start, so a stopping run spawns nothing more.
    pub(crate) fn halt(&mut self) {
        self.owed = 0;
    }

    /// Starts still waiting for room under the cap.
    pub(crate) fn owed(&self) -> usize {
        self.owed
    }

    /// Users alive, retiring ones included.
    #[cfg(test)]
    pub(crate) fn live(&self) -> usize {
        self.live.len()
    }

    /// The user count the schedule has asked for: live less retiring, plus owed.
    #[cfg(test)]
    pub(crate) fn target(&self) -> usize {
        self.live.iter().filter(|(_, retiring)| !*retiring).count() + self.owed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Keys in spawn order from 1, so a test can name each user.
    fn spawner() -> impl FnMut() -> u32 {
        let mut next = 0;
        move || {
            next += 1;
            next
        }
    }

    #[test]
    fn a_start_at_the_cap_is_owed_until_a_retiring_user_exits() {
        let (mut roster, mut spawn) = (Roster::new(2), spawner());
        roster.start(&mut spawn);
        roster.start(&mut spawn);
        assert_eq!(roster.retire(), Some(2));
        roster.start(&mut spawn);
        assert_eq!((roster.live(), roster.owed(), roster.target()), (2, 1, 2));
        roster.exited(2);
        roster.refill(&mut spawn);
        assert_eq!((roster.live(), roster.owed(), roster.target()), (2, 0, 2));
        assert_eq!(roster.retire(), Some(3));
    }

    #[test]
    fn a_retire_takes_an_owed_start_first_then_the_newest_user_not_retiring() {
        let (mut roster, mut spawn) = (Roster::new(2), spawner());
        roster.start(&mut spawn);
        roster.start(&mut spawn);
        assert_eq!(roster.retire(), Some(2));
        roster.start(&mut spawn);
        assert_eq!(roster.retire(), None);
        assert_eq!(roster.owed(), 0);
        assert_eq!(roster.retire(), Some(1));
        assert_eq!(roster.retire(), None);
        assert_eq!((roster.live(), roster.target()), (2, 0));
    }

    #[test]
    fn a_halt_drops_every_owed_start_and_a_lone_exit_leaves_the_roster() {
        let (mut roster, mut spawn) = (Roster::new(1), spawner());
        roster.start(&mut spawn);
        roster.start(&mut spawn);
        roster.halt();
        roster.exited(1);
        roster.refill(&mut spawn);
        assert_eq!((roster.live(), roster.owed(), roster.target()), (0, 0, 0));
    }

    #[test]
    fn live_less_retiring_plus_owed_is_always_the_scheduled_target() {
        // A fixed linear congruential sequence stands in for a property-test generator.
        let mut seed: u64 = 0x2545_f491_4f6c_dd1d;
        let mut roll = move |n: u64| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) % n
        };
        for case in 0..500 {
            let cap = 1 + roll(8) as usize;
            let (mut roster, mut spawn) = (Roster::new(cap), spawner());
            let (mut target, mut retiring) = (0usize, Vec::<u32>::new());
            for step in 0..64 {
                match roll(3) {
                    0 if target < cap => {
                        roster.start(&mut spawn);
                        target += 1;
                    }
                    1 if target > 0 => {
                        retiring.extend(roster.retire());
                        target -= 1;
                    }
                    _ if !retiring.is_empty() => {
                        let key = retiring.swap_remove(roll(retiring.len() as u64) as usize);
                        roster.exited(key);
                        roster.refill(&mut spawn);
                    }
                    _ => {}
                }
                assert_eq!(roster.target(), target, "case {case} step {step}");
                assert!(roster.live() <= cap, "case {case} step {step}");
            }
        }
    }
}
