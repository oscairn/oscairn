// SPDX-License-Identifier: AGPL-3.0-or-later
//! The stream the `android` profile asks for (hosts/common/profiles/android.json, the engine's built-in of that id).

/// The profile this app runs as.
pub const ID: &str = "android";
const SHIPPED: &str = include_str!("../../../common/profiles/android.json");

#[derive(Debug, PartialEq, Eq)]
pub struct Audio {
    pub name: String,
    pub rate: u32,
    pub frames: u32,
    pub outputs: u32,
}

/// The shipped profile's audio. Output only: an input stream needs the RECORD_AUDIO permission, which the app does
/// not ask for yet.
pub fn shipped() -> Result<Audio, String> {
    parse(SHIPPED)
}

fn parse(text: &str) -> Result<Audio, String> {
    let json: serde_json::Value = serde_json::from_str(text).map_err(|e| format!("the profile: {e}"))?;
    if json["id"] != ID {
        return Err(format!("the profile is not {ID:?}"));
    }
    let audio = &json["audio"];
    let number = |value: &serde_json::Value, what: &str, range: std::ops::RangeInclusive<u64>| {
        value.as_u64().filter(|n| range.contains(n)).map(|n| n as u32).ok_or_else(|| format!("the profile's audio {what} is missing or out of range"))
    };
    Ok(Audio {
        name: json["name"].as_str().unwrap_or(ID).chars().take(80).collect(),
        rate: number(&audio["rates"][0], "rate", 8_000..=192_000)?,
        frames: number(&audio["block"], "block", 16..=8_192)?,
        outputs: number(&audio["outputs"], "outputs", 1..=32)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shipped_profile_asks_for_stereo_at_48_khz() {
        assert_eq!(shipped(), Ok(Audio { name: "Android phone or tablet".into(), rate: 48_000, frames: 192, outputs: 2 }));
    }

    #[test]
    fn another_profile_or_a_bad_block_is_refused() {
        assert!(parse(r#"{"id":"kick","audio":{"rates":[48000],"block":192,"outputs":2}}"#).is_err());
        assert!(parse(r#"{"id":"android","audio":{"rates":[48000],"block":0,"outputs":2}}"#).is_err());
        assert!(parse(r#"{"id":"android","audio":{"rates":[48000],"block":4294967488,"outputs":2}}"#).is_err());
        assert!(parse("{").is_err());
    }
}
