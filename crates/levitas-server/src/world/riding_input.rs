//! The movement keys a rider holds, from the Player Input packet ("Java Edition
//! protocol" on the Minecraft Wiki, Player Input: forward, backward, left, right, jump,
//! sneak and sprint flags).
//!
//! Vanilla clients move the mounts they steer themselves and send where they went
//! (Move Vehicle). Until a pilot's client does, the server moves a happy ghast from
//! these keys, as the wiki's Happy Ghast page describes riding one: forward flies where
//! the pilot looks, backward the opposite way (so looking up and going back flies down),
//! strafing left or right flies sideways without climbing, and jump flies straight up.
//! There is no key for down. Keys held together add up, at the same overall speed.

use super::Player;

pub(super) const FORWARD: u8 = 0x01;
pub(super) const BACKWARD: u8 = 0x02;
pub(super) const LEFT: u8 = 0x04;
pub(super) const RIGHT: u8 = 0x08;
pub(super) const JUMP: u8 = 0x10;

/// The keys a player holds (the forward key also as the older `forward` flag).
pub(super) fn keys(p: &Player) -> u8 {
    p.input | if p.forward { FORWARD } else { 0 }
}

/// Where flying keys `input` take a rider looking along `yaw` and `pitch` (degrees):
/// a direction of length 1, or zero when no key moves it.
pub(super) fn flight(input: u8, yaw: f32, pitch: f32) -> [f64; 3] {
    let (yaw, pitch) = (f64::from(yaw).to_radians(), f64::from(pitch).to_radians());
    let look = [
        -yaw.sin() * pitch.cos(),
        -pitch.sin(),
        yaw.cos() * pitch.cos(),
    ];
    // Facing south (+z), the left hand points east (+x).
    let left = [yaw.cos(), 0.0, yaw.sin()];
    let mut d = [0.0f64; 3];
    let mut add = |v: [f64; 3], by: f64| {
        for i in 0..3 {
            d[i] += v[i] * by;
        }
    };
    if input & FORWARD != 0 {
        add(look, 1.0);
    }
    if input & BACKWARD != 0 {
        add(look, -1.0);
    }
    if input & LEFT != 0 {
        add(left, 1.0);
    }
    if input & RIGHT != 0 {
        add(left, -1.0);
    }
    if input & JUMP != 0 {
        add([0.0, 1.0, 0.0], 1.0);
    }
    let length = d.iter().map(|v| v * v).sum::<f64>().sqrt();
    if length < 1e-9 {
        [0.0; 3]
    } else {
        d.map(|v| v / length)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: [f64; 3], b: [f64; 3]) -> bool {
        (0..3).all(|i| (a[i] - b[i]).abs() < 1e-9)
    }

    #[test]
    fn keys_fly_along_the_look_sideways_and_up() {
        // Facing south, level.
        assert!(close(flight(FORWARD, 0.0, 0.0), [0.0, 0.0, 1.0]));
        assert!(close(flight(BACKWARD, 0.0, 0.0), [0.0, 0.0, -1.0]));
        assert!(close(flight(LEFT, 0.0, 0.0), [1.0, 0.0, 0.0]));
        assert!(close(flight(RIGHT, 0.0, 0.0), [-1.0, 0.0, 0.0]));
        assert!(close(flight(JUMP, 0.0, 0.0), [0.0, 1.0, 0.0]));
        // Strafing never climbs, even looking up.
        assert!(flight(LEFT, 0.0, -60.0)[1].abs() < 1e-9);
        // Looking up and going back flies down.
        assert!(flight(BACKWARD, 0.0, -45.0)[1] < 0.0);
        // Facing west, the left hand points south.
        assert!(close(flight(LEFT, 90.0, 0.0), [0.0, 0.0, 1.0]));
        // Opposite keys cancel; several add up to the same speed.
        assert_eq!(flight(FORWARD | BACKWARD, 0.0, 0.0), [0.0; 3]);
        let both = flight(FORWARD | JUMP, 0.0, 0.0);
        assert!((both.iter().map(|v| v * v).sum::<f64>() - 1.0).abs() < 1e-9);
        assert_eq!(flight(0, 30.0, 10.0), [0.0; 3]);
    }
}
