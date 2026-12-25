// The player's own crosshair, as CS2 decoded it from the demo, drawn by CS:GO with the same pixels.
// CS2 has the sizes in pixels of the recording. CS:GO scales some of its own by the picture height and rounds, so they are
// chosen to end up on the same whole pixels. It takes them when the player spawns.
use serde_json::Value;

/// Console lines for a recording `height` pixels high, or None without a crosshair in the data
pub fn commands(json: &str, height: u32) -> Option<Vec<String>> {
    let v: Value = serde_json::from_str(json).ok()?;
    let text = |k: &str| match &v[k] {
        Value::String(s) => Some(s.trim().to_string()),
        Value::Null => None,
        o => Some(o.to_string()),
    };
    let num = |k: &str| match text(k)?.as_str() {
        "true" => Some(1.0),
        "false" => Some(0.0),
        s => s.parse::<f64>().ok().filter(|n| n.is_finite()),
    };
    let style = num("cl_crosshairstyle")?;
    let (size, thick, gap) = values(num("cl_crosshair_length")? as i64, num("cl_crosshair_thickness")? as i64, num("cl_crosshair_gap")? as i64, height);
    let mut out = vec!["crosshair 1".to_string(), "cl_show_observer_crosshair 0".into(), "cl_observed_bot_crosshair 0".into(), "cl_crosshairgap_useweaponvalue 0".into()];
    let mut set = |k: &str, n: Option<f64>| if let Some(n) = n { out.push(format!("{k} {}", (n * 10000.0).round() / 10000.0)) };
    set("cl_crosshairstyle", Some(style));
    set("cl_crosshairsize", Some(size));
    set("cl_crosshairthickness", Some(thick));
    set("cl_crosshairgap", Some(gap));
    // the same for the style with a gap of its own
    set("cl_fixedcrosshairgap", Some(gap));
    set("cl_crosshaircolor", Some(5.0));
    for c in ["r", "g", "b"] { set(&format!("cl_crosshaircolor_{c}"), num(&format!("cl_crosshaircolor_{c}"))); }
    set("cl_crosshairalpha", num("cl_crosshaircolor_a"));
    set("cl_crosshairusealpha", Some(1.0));
    // the outline of CS2 is always one pixel
    set("cl_crosshair_outlinethickness", Some(1.0));
    for k in ["cl_crosshairdot", "cl_crosshair_t", "cl_crosshair_drawoutline", "cl_crosshair_recoil", "cl_crosshair_sniper_width"] { set(k, num(k)); }
    for k in ["splitdist", "splitalpha_innermod", "splitalpha_outermod", "maxdist_splitratio"] { let k = format!("cl_crosshair_dynamic_{k}"); set(&k, num(&k)); }
    Some(out)
}

/// cl_crosshairsize, cl_crosshairthickness and cl_crosshairgap for marks of CS2. Between two marks CS2 leaves
/// 2 * gap pixels, one less with an odd thickness; CS:GO leaves 2 * (4 + gap) + thickness at any height, but
/// multiplies size and thickness by height / 480
fn values(length: i64, thick: i64, gap: i64, height: u32) -> (f64, f64, f64) {
    let (h, thick) = (height as f64, thick.max(1));
    (length as f64 * 480.0 / h, thick as f64 * 480.0 / h, (gap - (thick + 1) / 2 - 4) as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_pixels_in_both_games() {
        // height, length, thickness and gap of CS2, and the hole measured in its recording
        for (height, length, thick, gap, hole) in [(720, 2, 2, 1, 2), (1080, 2, 2, 1, 2), (1080, 3, 1, 2, 3), (720, 2, 1, 1, 1)] {
            let (s, t, g) = values(length, thick, gap, height);
            let px = |v: f64| (v * height as f64 / 480.0).round() as i64;
            assert_eq!((px(s), px(t).max(1), 2 * (4 + g as i64) + thick), (length, thick, hole));
        }
    }

    #[test]
    fn reads_the_console_values() {
        let j = r#"{"cl_crosshairstyle": "4", "cl_crosshair_length": "2", "cl_crosshair_gap": "1", "cl_crosshair_thickness": "2", "cl_crosshair_drawoutline": "1",
            "cl_crosshaircolor_r": "255", "cl_crosshaircolor_g": "254", "cl_crosshaircolor_b": "253", "cl_crosshaircolor_a": "255", "cl_crosshair_t": "false", "cl_crosshairdot": 1}"#;
        let c = commands(j, 720).unwrap();
        for l in ["cl_crosshairstyle 4", "cl_crosshairsize 1.3333", "cl_crosshairthickness 1.3333", "cl_crosshairgap -4", "cl_crosshaircolor 5", "cl_crosshaircolor_g 254", "cl_crosshairalpha 255", "cl_crosshair_t 0", "cl_crosshairdot 1", "cl_crosshair_drawoutline 1"] {
            assert!(c.iter().any(|x| x == l), "{l} is not in {c:?}");
        }
        assert_eq!(commands("{}", 720), None);
        // text from a file never becomes a command
        assert_eq!(commands(r#"{"cl_crosshairstyle": "4; quit"}"#, 720), None);
    }
}
