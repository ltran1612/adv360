//! `ledN.txt`: the six indicator LEDs (three per module).
//!
//! `[IND3]>[caps][255][0][0]`. The `layer` function carries one colour per
//! layer and is written as five lines (`[layd] [layk] [lay1] [lay2] [lay3]`).

use anyhow::{Result, anyhow, bail};
use serde::Serialize;

pub const IND_COUNT: usize = 6;
pub const FUNCTIONS: [&str; 8] = ["null", "caps", "nmlk", "sclk", "nkro", "prof", "layer", "batt"];
const LAYER_TOKENS: [&str; 5] = ["layd", "layk", "lay1", "lay2", "lay3"];

pub type Rgb = [u8; 3];

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Indicator {
    /// One of `FUNCTIONS`.
    pub function: String,
    /// Colour; for `layer`, one per layer (base, keypad, fn1, fn2, fn3).
    pub colors: [Rgb; 5],
}

impl Default for Indicator {
    fn default() -> Self {
        Indicator { function: "null".into(), colors: [[0; 3]; 5] }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lighting {
    pub ind: [Indicator; IND_COUNT],
    /// Lines we did not understand, kept verbatim.
    pub other: Vec<String>,
}

fn groups(s: &str) -> Vec<String> {
    s.split('[').skip(1).filter_map(|g| g.split(']').next()).map(|g| g.trim().to_ascii_lowercase()).collect()
}

pub fn parse_color(s: &str) -> Result<Rgb> {
    let s = s.trim();
    if let Some(h) = s.strip_prefix('#') {
        if h.len() == 6 {
            if let Ok(v) = u32::from_str_radix(h, 16) {
                return Ok([(v >> 16) as u8, (v >> 8) as u8, v as u8]);
            }
        }
        bail!("bad hex colour '{s}'");
    }
    let v: Vec<u8> = s
        .split(|c: char| !c.is_ascii_digit())
        .filter(|p| !p.is_empty())
        .map(|p| p.parse::<u8>().map_err(|_| anyhow!("colour component '{p}' is not 0-255")))
        .collect::<Result<_>>()?;
    match v.as_slice() {
        [r, g, b] => Ok([*r, *g, *b]),
        _ => bail!("colour must be #rrggbb or r,g,b"),
    }
}

impl Lighting {
    pub fn parse(text: &str) -> Lighting {
        let mut l = Lighting::default();
        for raw in text.lines() {
            let s = raw.trim();
            if s.is_empty() {
                continue;
            }
            let parsed = (|| {
                let (lhs, rhs) = s.split_once('>')?;
                let n: usize = groups(lhs).first()?.strip_prefix("ind")?.parse().ok()?;
                if !(1..=IND_COUNT).contains(&n) {
                    return None;
                }
                let g = groups(rhs);
                let f = g.first()?.as_str();
                let rgb = |g: &[String]| -> Rgb {
                    let mut c = [0u8; 3];
                    for (i, v) in g.iter().skip(1).take(3).enumerate() {
                        c[i] = v.parse().unwrap_or(0);
                    }
                    c
                };
                let ind = &mut l.ind[n - 1];
                if let Some(li) = LAYER_TOKENS.iter().position(|t| *t == f) {
                    ind.function = "layer".into();
                    ind.colors[li] = rgb(&g);
                } else if FUNCTIONS.contains(&f) && f != "layer" {
                    ind.function = f.into();
                    ind.colors = [rgb(&g); 5];
                } else {
                    return None;
                }
                Some(())
            })();
            if parsed.is_none() {
                l.other.push(s.to_string());
            }
        }
        l
    }

    pub fn to_text(&self) -> String {
        let mut out = String::new();
        let rgb = |c: &Rgb| format!("[{}][{}][{}]", c[0], c[1], c[2]);
        for (i, ind) in self.ind.iter().enumerate() {
            let p = format!("[IND{}]>", i + 1);
            match ind.function.as_str() {
                "layer" => {
                    for (t, c) in LAYER_TOKENS.iter().zip(&ind.colors) {
                        out += &format!("{p}[{t}]{}\r\n", rgb(c));
                    }
                }
                f @ ("null" | "batt") => out += &format!("{p}[{f}]\r\n"),
                f => out += &format!("{p}[{f}]{}\r\n", rgb(&ind.colors[0])),
            }
        }
        for o in &self.other {
            out += o;
            out += "\r\n";
        }
        out
    }

    /// `layer`: for function `layer`, which layer's colour to set (else all).
    pub fn set(&mut self, n: usize, function: Option<&str>, color: Option<Rgb>, layer: Option<usize>) -> Result<()> {
        if !(1..=IND_COUNT).contains(&n) {
            bail!("indicator must be 1-{IND_COUNT}");
        }
        let ind = &mut self.ind[n - 1];
        if let Some(f) = function {
            let f = f.to_ascii_lowercase();
            if !FUNCTIONS.contains(&f.as_str()) {
                bail!("function must be one of {}", FUNCTIONS.join(", "));
            }
            ind.function = f;
        }
        if let Some(c) = color {
            match layer {
                Some(l) if ind.function == "layer" => ind.colors[l] = c,
                _ => ind.colors = [c; 5],
            }
        }
        Ok(())
    }
}

pub fn function_desc(f: &str) -> &'static str {
    match f {
        "null" => "disabled",
        "caps" => "Caps Lock",
        "nmlk" => "Num Lock",
        "sclk" => "Scroll Lock",
        "nkro" => "NKRO mode",
        "prof" => "active profile",
        "layer" => "active layer (one colour per layer)",
        "batt" => "battery",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let t = "[IND1]>[prof][0][255][0]\r\n[IND2]>[caps][255][0][0]\r\n[IND3]>[layd][0][0][0]\r\n[IND3]>[layk][1][2][3]\r\n\
[IND3]>[lay1][4][5][6]\r\n[IND3]>[lay2][7][8][9]\r\n[IND3]>[lay3][10][11][12]\r\n[IND4]>[null]\r\n[IND5]>[null]\r\n[IND6]>[nmlk][0][0][255]\r\nweird\r\n";
        let l = Lighting::parse(t);
        assert_eq!(l.ind[2].colors[4], [10, 11, 12]);
        assert_eq!(l.to_text(), t);
        assert_eq!(parse_color("#ff8000").unwrap(), [255, 128, 0]);
        assert_eq!(parse_color("1, 2,3").unwrap(), [1, 2, 3]);
        assert!(parse_color("300,0,0").is_err());
    }
}
