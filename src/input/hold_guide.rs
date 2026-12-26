//! Only a fresh, uninterrupted two-key Mod chord can open the hold hint.
//! Its deadline also identifies the gesture to delayed UI work.
use std::time::{Duration, Instant};

const DELAY: Duration = Duration::from_millis(600);

#[derive(Default)]
pub(crate) struct HoldGuide {
    down: usize,
    buttons: u8,
    first: u32,
    pub(crate) deadline: Option<Instant>,
}

impl HoldGuide {
    /// Only transitions count. The hook skips repeats and passes zero for
    /// anything other than a physical Mod key that can start the hint.
    pub(crate) fn key(&mut self, modifier: u32, pressed: bool, now: Instant) {
        if !pressed {
            self.down -= 1;
            self.cancel();
            return;
        }
        self.down += 1;
        if self.down == 1 && self.buttons == 0 {
            self.first = modifier;
        } else if self.down == 2 && self.first != 0 && modifier != 0 && self.first != modifier {
            self.deadline = Some(now + DELAY);
        } else {
            self.cancel();
        }
    }

    /// None is wheel activity. Track even clicks captured by a pointer bind,
    /// which Windows won't subsequently report through GetAsyncKeyState.
    pub(crate) fn pointer(&mut self, edge: Option<(u8, bool)>) {
        if let Some((button, pressed)) = edge {
            if pressed {
                self.buttons |= 1 << button;
            } else {
                self.buttons &= !(1 << button);
            }
        }
        self.cancel();
    }

    pub(crate) fn cancel(&mut self) {
        self.first = 0;
        self.deadline = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALT: u32 = 1;
    const SHIFT: u32 = 4;

    #[test]
    fn windows_alt_arms_the_same_guide_in_both_orders() {
        let now = Instant::now();
        for (first, second) in [(8, ALT), (ALT, 8)] {
            let mut guide = HoldGuide::default();
            guide.key(first, true, now);
            guide.key(second, true, now);
            assert_eq!(guide.deadline, Some(now + DELAY));
        }
    }

    #[test]
    fn either_order_waits_six_hundred_ms_from_the_second_key() {
        for (first, second) in [(ALT, SHIFT), (SHIFT, ALT)] {
            let mut hold = HoldGuide::default();
            let t = Instant::now();
            hold.key(first, true, t);
            assert_eq!(hold.deadline, None);
            let second_down = t + Duration::from_secs(1);
            hold.key(second, true, second_down);
            assert_eq!(
                hold.deadline,
                Some(second_down + Duration::from_millis(600))
            );
            hold.key(first, false, second_down + Duration::from_millis(599));
            assert_eq!(hold.deadline, None);
            hold.key(second, false, second_down + DELAY);
            hold.key(first, true, second_down + DELAY);
            hold.key(second, true, second_down + DELAY);
            assert_eq!(hold.deadline, Some(second_down + DELAY * 2));
            hold.key(second, false, second_down + DELAY * 3);
            assert_eq!(hold.deadline, None);
        }
    }

    #[test]
    fn stale_timers_and_repeated_sides_cannot_open_another_hint() {
        let mut hold = HoldGuide::default();
        let t = Instant::now();
        hold.key(ALT, true, t);
        hold.key(ALT, true, t);
        assert_eq!(hold.deadline, None);
        hold.key(ALT, false, t);
        hold.key(ALT, false, t);
        hold.key(ALT, true, t);
        hold.key(SHIFT, true, t);
        let stale = hold.deadline.unwrap();
        hold.cancel();
        assert_eq!(hold.deadline, None);
        hold.key(SHIFT, false, t);
        hold.key(ALT, false, t);
        let later = t + Duration::from_millis(450);
        hold.key(SHIFT, true, later);
        hold.key(ALT, true, later);
        assert!(hold.deadline.unwrap() > stale);
    }

    #[test]
    fn keys_before_between_or_after_the_modifiers_block_the_hint() {
        for position in 0..3 {
            let mut hold = HoldGuide::default();
            let t = Instant::now();
            let mut keys = vec![SHIFT, ALT];
            keys.insert(position, 0);
            for key in keys {
                hold.key(key, true, t);
            }
            assert_eq!(hold.deadline, None);
            hold.key(0, false, t);
            assert_eq!(hold.deadline, None);
        }
        let mut hold = HoldGuide::default();
        let t = Instant::now();
        hold.key(SHIFT, true, t);
        hold.key(0, true, t);
        hold.key(0, false, t);
        hold.key(ALT, true, t);
        assert_eq!(hold.deadline, None, "Shift was already used to type");
    }

    #[test]
    fn mouse_buttons_and_wheel_cancel_even_between_modifiers() {
        for edge in [None, Some((4, true))] {
            let mut hold = HoldGuide::default();
            let t = Instant::now();
            hold.key(ALT, true, t);
            hold.pointer(edge);
            hold.key(SHIFT, true, t);
            assert_eq!(hold.deadline, None);
            let mut hold = HoldGuide::default();
            hold.key(ALT, true, t);
            hold.key(SHIFT, true, t);
            hold.pointer(edge);
            assert_eq!(hold.deadline, None);
        }
        let mut hold = HoldGuide::default();
        let t = Instant::now();
        hold.pointer(Some((1, true)));
        hold.key(ALT, true, t);
        hold.key(SHIFT, true, t);
        assert_eq!(hold.deadline, None);
    }
}
