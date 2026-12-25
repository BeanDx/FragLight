// Crosshair codes in demos: the characters are digits of a number with the base 57, the last one the highest.
// The first byte of the number is the sum of the others.
//   CS + 44 characters        sizes in pixels on the screen of whoever made the code
//   CSGO-xxxxx-... (25)       older demos: sizes in the units of CS:GO. CS2 can't read these
use serde_json::{Map, Value};

const ALPHABET: &[u8; 57] = b"ABCDEFGHJKLMNOPQRSTUVWXYZabcdefhijkmnopqrstuvwxyz23456789";

/// The bytes of a code, the highest first
fn bytes<const N: usize>(digits: impl DoubleEndedIterator<Item = u8>) -> Option<[u8; N]> {
    let mut b = [0u8; N];
    for c in digits.rev() {
        let mut carry = ALPHABET.iter().position(|a| *a == c)? as u32;
        for x in b.iter_mut().rev() {
            carry += *x as u32 * 57;
            *x = carry as u8;
            carry >>= 8;
        }
        if carry != 0 { return None; }
    }
    Some(b)
}

/// Console variables of CS2 that the code stands for on a screen of this height, as the game itself sets and
/// prints them. None: not a code
pub fn decode(code: &str, height: u32) -> Option<Map<String, Value>> {
    if is_old(code) { old(code, height) } else { new(code, height) }
}

/// Whether CS2 doesn't know the code and shows the crosshair of this PC's player instead
pub fn is_old(code: &str) -> bool {
    code.starts_with("CSGO-")
}

fn short(v: f64) -> String {
    ((v.min(1.0) * 100.0).round() / 100.0).to_string()
}

fn new(code: &str, height: u32) -> Option<Map<String, Value>> {
    let b: [u8; 32] = bytes(code.strip_prefix("CS").filter(|c| c.len() == 44)?.bytes())?;
    if b[0] != b[1..].iter().fold(0u8, |s, x| s.wrapping_add(*x)) || b[1] != 1 { return None; }
    // the sizes are pixels on the screen of whoever made the code
    let made = u16::from_le_bytes([b[2], b[3]]) as f32;
    if made == 0.0 { return None; }
    let scale = height as f32 / made;
    let px = |v: i32| (v.abs() as f32 * scale).round().max((v != 0) as u8 as f32) as i32 * v.signum();
    let gap = i16::from_le_bytes([b[14], b[15]]) as i32;
    let split = u32::from_le_bytes([b[19], b[20], b[21], 0]);
    let share = |from: u32, bits: u32| (split >> from & ((1 << bits) - 1)) as f64;
    let mut m = Map::new();
    let mut set = |n: &str, v: String| m.insert(format!("cl_crosshair{n}"), v.into());
    set("_screen_height", height.to_string());
    set("style", (b[4] & 31).min(9).to_string());
    set("_recoil", (b[4] & 32 != 0).to_string());
    set("dot", (b[4] & 64 != 0).to_string());
    set("_t", (b[4] & 128 != 0).to_string());
    for (i, c) in ["r", "g", "b", "a"].iter().enumerate() {
        set(&format!("color_{c}"), b[5 + i].to_string());
        set(&format!("outline_{c}"), b[9 + i].to_string());
    }
    set("_thickness", px((b[13] & 63).min(32) as i32).to_string());
    set("_drawoutline", (b[13] >> 6).min(2).to_string());
    set("_gap", px(gap.clamp(-3840, 3840)).to_string());
    set("_length", px(b[16] as i32).to_string());
    set("_dynamic_spread_limit", px(b[17] as i32).min(255).to_string());
    set("_dynamic_splitdist", px((b[18] & 127) as i32).to_string());
    set("_dynamic_splitalpha_innermod", short(share(0, 6) / 50.0));
    set("_dynamic_splitalpha_outermod", short(share(6, 7) / 100.0 + 0.3));
    set("_dynamic_maxdist_splitratio", short(share(13, 7) / 100.0));
    Some(m)
}

fn old(code: &str, height: u32) -> Option<Map<String, Value>> {
    let digits: String = code.strip_prefix("CSGO-")?.split('-').collect();
    let b: [u8; 19] = bytes(Some(digits).filter(|d| d.len() == 25)?.into_bytes().into_iter())?;
    let b = &b[1..];
    if b[0] != b[1..].iter().fold(0u8, |s, x| s.wrapping_add(*x)) { return None; }
    // CS:GO multiplies by height / 480 and leaves 2 * (4 + floor(gap)) + thickness pixels between two marks at any
    // height; CS2 leaves 2 * gap, one less with an odd thickness
    let px = |tenths: u32| (tenths as f64 / 10.0 * height as f64 / 480.0).round() as i64;
    let thick = px(b[12] as u32).max(1);
    let gap = (b[2] as i8 as i64).div_euclid(10) + 4 + (thick + 1) / 2;
    let rgb = match b[10] & 7 {
        0 => [250, 50, 50],
        1 => [50, 250, 50],
        2 => [250, 250, 50],
        3 => [50, 50, 250],
        4 => [50, 250, 250],
        _ => [b[4], b[5], b[6]],
    };
    let mut m = Map::new();
    let mut set = |n: &str, v: String| m.insert(format!("cl_crosshair{n}"), v.into());
    set("_screen_height", height.to_string());
    // the games count their styles differently
    set("style", match b[13] >> 1 & 7 { 1 => 4, 3 => 2, s => s }.to_string());
    set("_recoil", (b[8] & 128 != 0).to_string());
    set("dot", (b[13] & 16 != 0).to_string());
    set("_t", (b[13] & 128 != 0).to_string());
    for (c, v) in ["r", "g", "b"].iter().zip(rgb) {
        set(&format!("color_{c}"), v.to_string());
        set(&format!("outline_{c}"), "0".into());
    }
    set("color_a", if b[13] & 64 != 0 { b[7] } else { 200 }.to_string());
    set("outline_a", "255".into());
    set("_thickness", thick.to_string());
    set("_drawoutline", (b[10] >> 3 & 1).to_string());
    set("_gap", gap.to_string());
    set("_length", px((b[15] as u32 & 31) << 8 | b[14] as u32).to_string());
    set("_dynamic_splitdist", (b[8] & 127).to_string());
    set("_dynamic_splitalpha_innermod", short((b[10] >> 4) as f64 / 10.0));
    set("_dynamic_splitalpha_outermod", short((b[11] & 15) as f64 / 10.0));
    set("_dynamic_maxdist_splitratio", short((b[11] >> 4) as f64 / 10.0));
    Some(m)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The values were read from the console of the game
    #[test]
    fn codes_mean_what_the_game_says() {
        let is = |code: &str, height: u32, values: &[(&str, &str)]| {
            let m = decode(code, height).unwrap();
            for (n, v) in values { assert_eq!(m[&format!("cl_crosshair{n}")], *v, "{code} {height} {n}"); }
        };
        let a = "CSXUVZC2HjaDrSWBzKd53sv9ENCLUCR3zaEjBo6u7sRXwN";
        is(a, 1080, &[
            ("style", "4"), ("_length", "3"), ("_thickness", "1"), ("_gap", "2"), ("_drawoutline", "1"), ("color_r", "0"), ("color_g", "255"), ("color_b", "255"),
            ("color_a", "255"), ("outline_a", "255"), ("dot", "false"), ("_t", "false"), ("_recoil", "false"), ("_dynamic_splitdist", "7"),
            ("_dynamic_spread_limit", "255"), ("_dynamic_splitalpha_innermod", "1"), ("_dynamic_splitalpha_outermod", "0.4"), ("_dynamic_maxdist_splitratio", "0.3"),
        ]);
        is(a, 720, &[("_length", "2"), ("_thickness", "1"), ("_gap", "1"), ("_screen_height", "720")]);
        is("CSEdromTGM7ij4BWeDiWRhvP5pGSYTZoO3TFLyE2uKT4PF", 720, &[
            ("_length", "2"), ("_thickness", "2"), ("_gap", "1"), ("_drawoutline", "0"), ("_dynamic_splitdist", "2"), ("_dynamic_spread_limit", "170"),
            ("_dynamic_splitalpha_innermod", "0"), ("_dynamic_splitalpha_outermod", "1"), ("_dynamic_maxdist_splitratio", "1"),
        ]);
        // a wrong last character
        assert!(decode("CSEdromTGM7ij4BWeDiWRhvP5pGSYTZoO3TFLyE2uKT4PA", 720).is_none());
        for c in ["", "CS", "CSGO-", "CSGO-abcde", "CS\u{e9}"] { assert!(decode(c, 720).is_none()); }
    }

    #[test]
    fn old_codes_are_turned_into_pixels() {
        // size 1, thickness 0.9, gap -3.4, cyan, no outline: the game made 2, 2 and 1 of it on a screen 960 high
        let m = decode("CSGO-qemtZ-eRb5R-2x37b-yeFmx-LcvvE", 960).unwrap();
        for (n, v) in [("_length", "2"), ("_thickness", "2"), ("_gap", "1"), ("style", "4"), ("color_r", "50"), ("color_g", "250"), ("_drawoutline", "0"), ("dot", "false")] {
            assert_eq!(m[&format!("cl_crosshair{n}")], v, "{n}");
        }
    }
}
