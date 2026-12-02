// Power source and battery level, read from `pmset -g batt`. Used by the
// "pause on low battery" option so a laptop isn't kept awake until it dies.

use std::process::Command;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Power {
    pub on_battery: bool,
    /// None on a Mac without a battery.
    pub percent: Option<u8>,
}

impl Power {
    /// Running on battery at or under `threshold` percent (0 = never low).
    pub fn low(&self, threshold: u8) -> bool {
        threshold > 0 && self.on_battery && self.percent.is_some_and(|p| p <= threshold)
    }
}

/// The output looks like:
///   Now drawing from 'Battery Power'
///    -InternalBattery-0 (id=1234)  87%; discharging; 4:31 remaining present: true
/// A desktop prints only the first line, with 'AC Power'.
pub fn parse(out: &str) -> Option<Power> {
    let first = out.lines().next()?;
    if !first.contains("drawing from") {
        return None;
    }
    let percent = out.find('%').and_then(|end| {
        let digits = out[..end].bytes().rev().take_while(u8::is_ascii_digit).count();
        out[end - digits..end].parse().ok()
    });
    Some(Power { on_battery: first.contains("Battery"), percent })
}

pub fn read() -> Option<Power> {
    let out = Command::new("/usr/bin/pmset").args(["-g", "batt"]).output().ok()?;
    parse(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(test)]
mod tests {
    use super::*;

    const BATT: &str = "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=23658595)\t17%; discharging; 0:52 remaining present: true\n";
    const AC: &str = "Now drawing from 'AC Power'\n -InternalBattery-0 (id=23658595)\t100%; charged; 0:00 remaining present: true\n";
    const DESKTOP: &str = "Now drawing from 'AC Power'\n";

    #[test]
    fn reads_source_and_level() {
        assert_eq!(parse(BATT), Some(Power { on_battery: true, percent: Some(17) }));
        assert_eq!(parse(AC), Some(Power { on_battery: false, percent: Some(100) }));
        assert_eq!(parse(DESKTOP), Some(Power { on_battery: false, percent: None }));
        assert_eq!(parse(""), None);
        assert_eq!(parse("pmset: command failed"), None);
    }

    #[test]
    fn low_only_on_battery_at_or_under_the_threshold() {
        let batt = parse(BATT).unwrap();
        assert!(batt.low(20));
        assert!(batt.low(17));
        assert!(!batt.low(16));
        assert!(!batt.low(0)); // option off
        // Plugged in at a low level is fine: it is charging.
        assert!(!Power { on_battery: false, percent: Some(5) }.low(20));
        assert!(!parse(DESKTOP).unwrap().low(20));
    }
}
