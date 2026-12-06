//! The VR headset's controllers as host pad slot 0 (`larp_gpu::vr::pad`):
//! merged into the pad there, if one is, else the pad there. The title's
//! rumble on that slot goes to them too.

use super::{PadState, Rumbler, Source};
use larp_gpu::vr::pad;

/// `host`, with the controllers in slot 0 while VR wants them.
pub(super) fn wrap(host: Box<dyn Source>) -> Box<dyn Source> {
    if !pad::wanted() {
        return host;
    }
    tracing::info!("host pads: the VR controllers are pad slot 0 while they are active");
    Box::new(Controllers { host })
}

struct Controllers {
    host: Box<dyn Source>,
}

impl Source for Controllers {
    fn pad(&mut self, slot: usize) -> Option<PadState> {
        let host = self.host.pad(slot);
        if slot != 0 {
            return host;
        }
        match pad::pad() {
            Some(vr) => Some(merged(host.unwrap_or_default(), &vr)),
            None => host,
        }
    }

    fn keys(&mut self) -> Vec<super::KeyState> {
        self.host.keys()
    }

    fn rumbler(&self) -> Rumbler {
        let mut host = self.host.rumbler();
        Box::new(move |slot, low, high| {
            host(slot, low, high);
            if slot == 0 {
                pad::rumble(low, high);
            }
        })
    }
}

/// Both pads at once: a button either presses, the trigger pulled further,
/// each stick the one held further off its rest.
fn merged(host: PadState, vr: &pad::Pad) -> PadState {
    let further = |a: [f32; 2], b: [f32; 2]| {
        if b[0].hypot(b[1]) > a[0].hypot(a[1]) {
            b
        } else {
            a
        }
    };
    let left = further([host.left_x, host.left_y], vr.left_stick);
    let right = further([host.right_x, host.right_y], vr.right_stick);
    PadState {
        buttons: host.buttons | vr.buttons,
        left_trigger: host.left_trigger.max(vr.left_trigger),
        right_trigger: host.right_trigger.max(vr.right_trigger),
        left_x: left[0],
        left_y: left[1],
        right_x: right[0],
        right_y: right[1],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_controllers_and_a_pad_press_together() {
        let host = PadState {
            buttons: super::super::A,
            left_trigger: 0.2,
            left_x: 0.5,
            ..PadState::default()
        };
        let vr = pad::Pad {
            buttons: pad::buttons::UP | pad::buttons::VIEW,
            left_trigger: 0.9,
            left_stick: [0.1, 0.1],
            right_stick: [0.0, -1.0],
            ..pad::Pad::default()
        };
        let m = merged(host, &vr);
        assert_eq!(
            m.buttons,
            super::super::A | super::super::UP | super::super::VIEW
        );
        assert_eq!(m.left_trigger, 0.9);
        assert_eq!((m.left_x, m.left_y), (0.5, 0.0));
        assert_eq!((m.right_x, m.right_y), (0.0, -1.0));
    }

    #[test]
    fn the_buttons_mean_the_same_on_both_sides() {
        use super::super::*;
        assert_eq!(
            [
                MENU,
                VIEW,
                A,
                B,
                X,
                Y,
                UP,
                DOWN,
                LEFT,
                RIGHT,
                LEFT_SHOULDER,
                RIGHT_SHOULDER,
                LEFT_STICK,
                RIGHT_STICK
            ],
            [
                pad::buttons::MENU,
                pad::buttons::VIEW,
                pad::buttons::A,
                pad::buttons::B,
                pad::buttons::X,
                pad::buttons::Y,
                pad::buttons::UP,
                pad::buttons::DOWN,
                pad::buttons::LEFT,
                pad::buttons::RIGHT,
                pad::buttons::LEFT_SHOULDER,
                pad::buttons::RIGHT_SHOULDER,
                pad::buttons::LEFT_STICK,
                pad::buttons::RIGHT_STICK,
            ]
        );
    }
}
