#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Timecode(pub u64);

impl Timecode {
    pub fn from_seconds(value: &str) -> Option<Self> {
        let value = value.trim();
        let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
        if value.is_empty() || value == "." || !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let seconds = if whole.is_empty() {
            0
        } else {
            whole.parse::<u64>().ok()?
        };
        let mut millis = 0;
        for (digit, scale) in fraction.bytes().zip([100, 10, 1]) {
            millis += u64::from(digit - b'0') * scale;
        }
        if fraction
            .as_bytes()
            .get(3)
            .is_some_and(|digit| *digit >= b'5')
        {
            millis += 1;
        }
        Some(Self(seconds.checked_mul(1000)?.checked_add(millis)?))
    }

    pub fn from_parts(parts: &[String; 4]) -> Option<Self> {
        let [hours, minutes, seconds, millis] =
            parts.each_ref().map(|part| part.trim().parse::<u64>());
        let (hours, minutes, seconds, millis) =
            (hours.ok()?, minutes.ok()?, seconds.ok()?, millis.ok()?);
        if minutes > 59 || seconds > 59 || millis > 999 {
            return None;
        }
        Some(Self(
            hours
                .checked_mul(3_600_000)?
                .checked_add(minutes * 60_000 + seconds * 1000 + millis)?,
        ))
    }

    pub fn parts(self) -> [String; 4] {
        [
            format!("{:02}", self.0 / 3_600_000),
            format!("{:02}", self.0 / 60_000 % 60),
            format!("{:02}", self.0 / 1000 % 60),
            format!("{:03}", self.0 % 1000),
        ]
    }

    pub fn seconds(self) -> String {
        format!("{}.{:03}", self.0 / 1000, self.0 % 1000)
    }

    pub fn clock(self, separator: &str) -> String {
        let [hours, minutes, seconds, millis] = self.parts();
        format!("{hours}{separator}{minutes}{separator}{seconds}.{millis}")
    }

    pub fn filename_time(self) -> String {
        format!("{:02}-{:02}", self.0 / 60_000, self.0 / 1000 % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_rounding() {
        let time = Timecode::from_seconds("3662.345").unwrap();
        assert_eq!(time.clock(":"), "01:01:02.345");
        assert_eq!(Timecode::from_parts(&time.parts()), Some(time));
        assert_eq!(Timecode::from_seconds("59.9995"), Some(Timecode(60_000)));
        for invalid in ["", ".", "NaN", "-1", "1.2.3", "18446744073709552"] {
            assert_eq!(Timecode::from_seconds(invalid), None);
        }
    }
}
