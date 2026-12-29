//! Códigos de mira CS2 (cs2-v1) e importação de convars do console.
//!
//! Referência do formato: csgo-sharecode, AkiVer, licença MIT.

use std::collections::BTreeMap;

use crate::{
    gamecfg::safe_value,
    settings::{Crosshair, read_crosshair},
};

const DIGITS: &[u8; 57] = b"ABCDEFGHJKLMNOPQRSTUVWXYZabcdefhijkmnopqrstuvwxyz23456789";
const RADIX: u16 = 57;
const DIGIT_COUNT: usize = 44;
const VERSION: u8 = 1;
const MIN_HEIGHT: u16 = 240;
const MAX_GAP: i16 = 3840;
const MAX_STYLE: u8 = 9;
const MAX_THICKNESS: u8 = 32;
const MAX_OUTLINE: u8 = 2;

type Payload = [u8; 32];

fn checksum(bytes: &Payload) -> u8 {
    bytes[1..].iter().copied().fold(0, u8::wrapping_add)
}

fn decode_bytes(code: &str) -> Option<Payload> {
    let digits = code.strip_prefix("CS")?.as_bytes();
    if digits.len() != DIGIT_COUNT {
        return None;
    }
    let mut bytes = [0; 32];
    // O código começa pelo dígito menos significativo, mas o bloco é big-endian.
    for digit in digits.iter().rev() {
        let mut carry = DIGITS.iter().position(|d| d == digit)? as u16;
        for byte in bytes.iter_mut().rev() {
            let value = u16::from(*byte) * RADIX + carry;
            let [high, low] = value.to_be_bytes();
            *byte = low;
            carry = u16::from(high);
        }
        if carry != 0 {
            return None;
        }
    }
    Some(bytes)
}

fn encode_bytes(mut bytes: Payload) -> String {
    let mut code = String::with_capacity(2 + DIGIT_COUNT);
    code.push_str("CS");
    for _ in 0..DIGIT_COUNT {
        let mut remainder = 0;
        for byte in &mut bytes {
            let value = u16::from_be_bytes([remainder as u8, *byte]);
            *byte = (value / RADIX) as u8;
            remainder = value % RADIX;
        }
        code.push(char::from(DIGITS[usize::from(remainder)]));
    }
    code
}

pub fn decode(code: &str) -> Option<Crosshair> {
    let bytes = decode_bytes(code)?;
    let height = u16::from_le_bytes([bytes[2], bytes[3]]);
    if bytes[0] != checksum(&bytes) || bytes[1] != VERSION || height == 0 {
        return None;
    }

    let flags = bytes[4];
    let gap = i16::from_le_bytes([bytes[14], bytes[15]]);
    let split = u32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]);
    let split_field = |shift: u32| ((split >> shift) & 0x7f) as u8;
    Some(Crosshair {
        cl_crosshairstyle: Some((flags & 0x1f).min(MAX_STYLE)),
        cl_crosshair_length: Some(bytes[16].into()),
        cl_crosshair_gap: Some(gap.clamp(-MAX_GAP, MAX_GAP).into()),
        cl_crosshair_thickness: Some((bytes[13] & 0x3f).min(MAX_THICKNESS).into()),
        cl_crosshair_screen_height: Some(height.max(MIN_HEIGHT).into()),
        cl_crosshair_drawoutline: Some((bytes[13] >> 6).min(MAX_OUTLINE)),
        cl_crosshaircolor_r: Some(bytes[5]),
        cl_crosshaircolor_g: Some(bytes[6]),
        cl_crosshaircolor_b: Some(bytes[7]),
        cl_crosshaircolor_a: Some(bytes[8]),
        cl_crosshairoutline_r: Some(bytes[9]),
        cl_crosshairoutline_g: Some(bytes[10]),
        cl_crosshairoutline_b: Some(bytes[11]),
        cl_crosshairoutline_a: Some(bytes[12]),
        cl_crosshairdot: Some(flags & 0x40 != 0),
        cl_crosshair_t: Some(flags & 0x80 != 0),
        cl_crosshair_recoil: Some(flags & 0x20 != 0),
        cl_crosshair_dynamic_spread_limit: Some(bytes[17].into()),
        cl_crosshair_dynamic_splitdist: Some(split_field(0).into()),
        cl_crosshair_dynamic_splitalpha_innermod: Some(f32::from(split_field(7).min(100)) / 100.),
        cl_crosshair_dynamic_splitalpha_outermod: Some(
            f32::from(split_field(14).min(70) + 30) / 100.,
        ),
        cl_crosshair_dynamic_maxdist_splitratio: Some(f32::from(split_field(21).min(100)) / 100.),
        cl_ironsight_dot_scale: Some(f32::from(bytes[22].min(190) + 10) / 100.),
        cl_ironsight_usecrosshaircolor: Some(split & (1 << 28) != 0),
        cl_crosshair_sniper_width: None,
    })
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("A exportação de mira exige um valor para {0}.")]
pub struct MissingConvar(pub &'static str);

fn finite(value: Option<f32>) -> Option<f32> {
    value.filter(|n| n.is_finite())
}

/// Gera um código com os valores padrão já usados na prévia do perfil.
/// Convars sem padrão conhecido precisam de um valor explícito.
pub fn encode(aim: &Crosshair) -> Result<String, MissingConvar> {
    let required = |value, name| finite(value).ok_or(MissingConvar(name));
    let split_distance = required(
        aim.cl_crosshair_dynamic_splitdist,
        "cl_crosshair_dynamic_splitdist",
    )?;
    let inner_alpha = required(
        aim.cl_crosshair_dynamic_splitalpha_innermod,
        "cl_crosshair_dynamic_splitalpha_innermod",
    )?;
    let outer_alpha = required(
        aim.cl_crosshair_dynamic_splitalpha_outermod,
        "cl_crosshair_dynamic_splitalpha_outermod",
    )?;
    let dot_scale = required(aim.cl_ironsight_dot_scale, "cl_ironsight_dot_scale")?;
    let use_crosshair_color = aim
        .cl_ironsight_usecrosshaircolor
        .ok_or(MissingConvar("cl_ironsight_usecrosshaircolor"))?;

    let ratio = finite(aim.cl_crosshair_dynamic_maxdist_splitratio).unwrap_or(0.35);
    let steps = |n: f32| (n * 100.).round() as u32;
    let split = (split_distance.clamp(0., 127.).round() as u32)
        | (steps(inner_alpha.clamp(0., 1.)) << 7)
        | ((steps(outer_alpha.clamp(0.3, 1.)) - 30) << 14)
        | (steps(ratio.clamp(0., 1.)) << 21)
        | (u32::from(use_crosshair_color) << 28);
    let height = finite(aim.cl_crosshair_screen_height)
        .unwrap_or(1080.)
        .clamp(MIN_HEIGHT.into(), u16::MAX.into())
        .round() as u16;
    let gap = finite(aim.cl_crosshair_gap)
        .unwrap_or(4.)
        .clamp(f32::from(-MAX_GAP), MAX_GAP.into())
        .round() as i16;
    let pixel = |value, default, max: u8| {
        finite(value)
            .unwrap_or(default)
            .clamp(0., max.into())
            .round() as u8
    };

    let mut bytes = [0; 32];
    bytes[1] = VERSION;
    bytes[2..4].copy_from_slice(&height.to_le_bytes());
    bytes[4] = aim.cl_crosshairstyle.unwrap_or(4).min(MAX_STYLE)
        | (u8::from(aim.cl_crosshair_recoil.unwrap_or(false)) << 5)
        | (u8::from(aim.cl_crosshairdot.unwrap_or(false)) << 6)
        | (u8::from(aim.cl_crosshair_t.unwrap_or(false)) << 7);
    bytes[5..13].copy_from_slice(&[
        aim.cl_crosshaircolor_r.unwrap_or(0),
        aim.cl_crosshaircolor_g.unwrap_or(255),
        aim.cl_crosshaircolor_b.unwrap_or(0),
        aim.cl_crosshaircolor_a.unwrap_or(255),
        aim.cl_crosshairoutline_r.unwrap_or(0),
        aim.cl_crosshairoutline_g.unwrap_or(0),
        aim.cl_crosshairoutline_b.unwrap_or(0),
        aim.cl_crosshairoutline_a.unwrap_or(255),
    ]);
    bytes[13] = pixel(aim.cl_crosshair_thickness, 2., MAX_THICKNESS)
        | (aim.cl_crosshair_drawoutline.unwrap_or(0).min(MAX_OUTLINE) << 6);
    bytes[14..16].copy_from_slice(&gap.to_le_bytes());
    bytes[16] = pixel(aim.cl_crosshair_length, 8., 255);
    bytes[17] = pixel(aim.cl_crosshair_dynamic_spread_limit, 255., 255);
    bytes[18..22].copy_from_slice(&split.to_le_bytes());
    bytes[22] = (steps(dot_scale.clamp(0.1, 2.)) - 10) as u8;
    bytes[0] = checksum(&bytes);
    Ok(encode_bytes(bytes))
}

pub fn import(text: &str) -> Option<Crosshair> {
    let text = text.trim();
    if let Some(aim) = decode(text) {
        return Some(aim);
    }
    let mut values = BTreeMap::new();
    for command in text.split([';', '\n', '\r']).map(str::trim) {
        let Some((name, value)) = command.split_once(char::is_whitespace) else {
            continue;
        };
        let name = match name.to_ascii_lowercase().as_str() {
            "cl_crosshairsize" => "cl_crosshair_length".to_owned(),
            "cl_crosshairgap" => "cl_crosshair_gap".to_owned(),
            "cl_crosshairthickness" => "cl_crosshair_thickness".to_owned(),
            "cl_crosshairalpha" => "cl_crosshaircolor_a".to_owned(),
            _ => name.to_ascii_lowercase(),
        };
        let value = value.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or(value);
        if safe_value(value) {
            values.insert(name, value);
        }
    }
    let crosshair = read_crosshair(|name| values.get(name).copied());
    (crosshair != Crosshair::default()).then_some(crosshair)
}

pub fn merge(current: &mut Crosshair, patch: Crosshair) {
    macro_rules! merge_fields {
        ($($field:ident),+ $(,)?) => {
            $(current.$field = patch.$field.or(current.$field);)+
        };
    }
    merge_fields!(
        cl_crosshairstyle,
        cl_crosshair_length,
        cl_crosshair_gap,
        cl_crosshair_thickness,
        cl_crosshair_screen_height,
        cl_crosshair_drawoutline,
        cl_crosshaircolor_r,
        cl_crosshaircolor_g,
        cl_crosshaircolor_b,
        cl_crosshaircolor_a,
        cl_crosshairoutline_r,
        cl_crosshairoutline_g,
        cl_crosshairoutline_b,
        cl_crosshairoutline_a,
        cl_crosshairdot,
        cl_crosshair_t,
        cl_crosshair_recoil,
        cl_crosshair_dynamic_spread_limit,
        cl_crosshair_dynamic_splitdist,
        cl_crosshair_dynamic_splitalpha_innermod,
        cl_crosshair_dynamic_splitalpha_outermod,
        cl_crosshair_dynamic_maxdist_splitratio,
        cl_ironsight_dot_scale,
        cl_ironsight_usecrosshaircolor,
        cl_crosshair_sniper_width,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = "CSvbPubOq37zTGqtsPTP5QTrp5CB4xFXiKRLfzJsm49ZRe";

    #[test]
    fn cs2_code_round_trips() {
        let aim = Crosshair {
            cl_crosshairstyle: Some(2),
            cl_crosshair_length: Some(5.),
            cl_crosshair_gap: Some(0.),
            cl_crosshair_thickness: Some(1.),
            cl_crosshair_screen_height: Some(768.),
            cl_crosshair_drawoutline: Some(0),
            cl_crosshaircolor_r: Some(255),
            cl_crosshaircolor_g: Some(0),
            cl_crosshaircolor_b: Some(0),
            cl_crosshaircolor_a: Some(255),
            cl_crosshairoutline_r: Some(0),
            cl_crosshairoutline_g: Some(0),
            cl_crosshairoutline_b: Some(0),
            cl_crosshairoutline_a: Some(255),
            cl_crosshairdot: Some(true),
            cl_crosshair_t: Some(false),
            cl_crosshair_recoil: Some(false),
            cl_crosshair_dynamic_spread_limit: Some(181.),
            cl_crosshair_dynamic_splitdist: Some(3.),
            cl_crosshair_dynamic_splitalpha_innermod: Some(1.),
            cl_crosshair_dynamic_splitalpha_outermod: Some(0.35),
            cl_crosshair_dynamic_maxdist_splitratio: Some(0.),
            cl_ironsight_dot_scale: Some(1.),
            cl_ironsight_usecrosshaircolor: Some(false),
            cl_crosshair_sniper_width: None,
        };
        let decoded = decode(EXAMPLE).unwrap();
        assert_eq!(decoded, aim);
        assert_eq!(encode(&decoded).unwrap(), EXAMPLE);
        assert_eq!(import(&format!(" \n{EXAMPLE}\t")), Some(aim));
    }

    #[test]
    fn encodes_signed_gap_and_uses_known_defaults() {
        let aim = Crosshair {
            cl_crosshair_gap: Some(-250.),
            cl_crosshair_dynamic_splitdist: Some(3.),
            cl_crosshair_dynamic_splitalpha_innermod: Some(0.29),
            cl_crosshair_dynamic_splitalpha_outermod: Some(0.35),
            cl_ironsight_dot_scale: Some(1.23),
            cl_ironsight_usecrosshaircolor: Some(true),
            ..Default::default()
        };
        let decoded = decode(&encode(&aim).unwrap()).unwrap();
        assert_eq!(decoded.cl_crosshair_gap, aim.cl_crosshair_gap);
        assert_eq!(decoded.cl_crosshair_screen_height, Some(1080.));
        assert_eq!(decoded.cl_crosshair_length, Some(8.));
        assert_eq!(decoded.cl_crosshaircolor_g, Some(255));
        assert_eq!(decoded.cl_crosshair_dynamic_maxdist_splitratio, Some(0.35));
        assert_eq!(decoded.cl_crosshair_dynamic_splitalpha_innermod, Some(0.29));
        assert_eq!(decoded.cl_ironsight_dot_scale, Some(1.23));
        assert_eq!(decoded.cl_ironsight_usecrosshaircolor, Some(true));

        assert_eq!(
            encode(&Crosshair {
                cl_ironsight_usecrosshaircolor: None,
                ..aim
            }),
            Err(MissingConvar("cl_ironsight_usecrosshaircolor"))
        );
    }

    #[test]
    fn rejects_invalid_cs2_codes_and_legacy_codes() {
        let bytes = decode_bytes(EXAMPLE).unwrap();
        let mut bad_checksum = bytes;
        bad_checksum[0] ^= 1;
        let mut bad_version = bytes;
        bad_version[1] = 2;
        bad_version[0] = checksum(&bad_version);
        let mut no_height = bytes;
        no_height[2..4].fill(0);
        no_height[0] = checksum(&no_height);
        let overflow = format!("CS{}", "9".repeat(DIGIT_COUNT));
        assert_eq!(decode_bytes(&overflow), None);
        for invalid in [
            encode_bytes(bad_checksum),
            encode_bytes(bad_version),
            encode_bytes(no_height),
            overflow,
            EXAMPLE.replacen('v', "0", 1),
            EXAMPLE.replacen("vb", "é", 1),
            EXAMPLE.replacen("CS", "XX", 1),
            format!("{EXAMPLE}A"),
            "CSGO-AAAAA-AAAAA-AAAAA-AAAAA-AAAAA".into(),
        ] {
            assert_eq!(decode(&invalid), None, "{invalid}");
            assert_eq!(import(&invalid), None, "{invalid}");
        }
    }

    #[test]
    fn clamps_fields_to_cs2_limits() {
        let mut bytes = decode_bytes(EXAMPLE).unwrap();
        bytes[2..4].copy_from_slice(&1_u16.to_le_bytes());
        bytes[4] = 0xff;
        bytes[13] = 0xff;
        bytes[14..16].copy_from_slice(&i16::MIN.to_le_bytes());
        bytes[18..23].fill(0xff);
        bytes[0] = checksum(&bytes);
        let aim = decode(&encode_bytes(bytes)).unwrap();
        assert_eq!(aim.cl_crosshairstyle, Some(9));
        assert_eq!(aim.cl_crosshair_drawoutline, Some(2));
        assert_eq!(aim.cl_crosshair_thickness, Some(32.));
        assert_eq!(aim.cl_crosshair_gap, Some(-3840.));
        assert_eq!(aim.cl_crosshair_screen_height, Some(240.));
        assert_eq!(aim.cl_crosshair_dynamic_splitdist, Some(127.));
        assert_eq!(aim.cl_crosshair_dynamic_splitalpha_innermod, Some(1.));
        assert_eq!(aim.cl_crosshair_dynamic_splitalpha_outermod, Some(1.));
        assert_eq!(aim.cl_crosshair_dynamic_maxdist_splitratio, Some(1.));
        assert_eq!(aim.cl_ironsight_dot_scale, Some(2.));
    }

    #[test]
    fn console_cfg_round_trips_all_supported_crosshair_values() {
        let aim = Crosshair {
            cl_crosshairstyle: Some(9),
            cl_crosshair_length: Some(4.5),
            cl_crosshair_gap: Some(-1.5),
            cl_crosshair_thickness: Some(2.),
            cl_crosshair_screen_height: Some(1080.),
            cl_crosshair_drawoutline: Some(2),
            cl_crosshaircolor_r: Some(10),
            cl_crosshaircolor_g: Some(100),
            cl_crosshaircolor_b: Some(200),
            cl_crosshaircolor_a: Some(250),
            cl_crosshairoutline_r: Some(20),
            cl_crosshairoutline_g: Some(120),
            cl_crosshairoutline_b: Some(220),
            cl_crosshairoutline_a: Some(240),
            cl_crosshairdot: Some(true),
            cl_crosshair_t: Some(false),
            cl_crosshair_recoil: Some(true),
            cl_crosshair_dynamic_spread_limit: Some(8.),
            cl_crosshair_dynamic_splitdist: Some(3.),
            cl_crosshair_dynamic_splitalpha_innermod: Some(1.),
            cl_crosshair_dynamic_splitalpha_outermod: Some(0.5),
            cl_crosshair_dynamic_maxdist_splitratio: Some(0.35),
            cl_ironsight_dot_scale: Some(1.25),
            cl_ironsight_usecrosshaircolor: Some(false),
            cl_crosshair_sniper_width: Some(4.),
        };
        let settings = crate::settings::Settings {
            crosshair: aim.clone(),
            ..Default::default()
        };
        let cfg = crate::gamecfg::generate(&settings, &[], None);
        assert_eq!(import(&cfg), Some(aim.clone()));

        let mut current = aim;
        merge(&mut current, import("cl_crosshairdot 0").unwrap());
        assert_eq!(current.cl_crosshairdot, Some(false));
        assert_eq!(current.cl_crosshaircolor_g, Some(100));
    }

    #[test]
    fn reads_only_known_crosshair_commands_and_converts_legacy_names() {
        let aim = import("bind x kill; cl_crosshairsize \"3.5\"\ncl_crosshairgap -2; cl_crosshairdot 1; cl_crosshairalpha 210; cl_crosshaircolor_r \"255;quit\"").unwrap();
        assert_eq!(aim.cl_crosshair_length, Some(3.5));
        assert_eq!(aim.cl_crosshair_gap, Some(-2.));
        assert_eq!(aim.cl_crosshairdot, Some(true));
        assert_eq!(aim.cl_crosshaircolor_a, Some(210));
        assert_eq!(aim.cl_crosshaircolor_r, None);
        assert_eq!(
            import("cl_crosshair_length NaN; cl_crosshair_unknown 1"),
            None
        );
    }
}
