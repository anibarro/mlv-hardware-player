//! 3D LUTs in Adobe/Resolve .cube format.

pub struct Lut {
    pub name: String,
    pub size: u32,
    /// RGBA, red fastest.
    pub data: Vec<[f32; 4]>,
}

pub fn parse_cube(name: &str, text: &str) -> Result<Lut, String> {
    let (mut size, mut data, mut one_d) = (0u32, vec![], false);
    let (mut lo, mut hi) = ([0f32; 3], [1f32; 3]);
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let mut w = line.split_whitespace();
        let first = w.next().unwrap_or("");
        let mut three = || -> Option<[f32; 3]> {
            let mut n = || w.next()?.parse().ok();
            Some([n()?, n()?, n()?])
        };
        match first {
            "LUT_3D_SIZE" | "LUT_1D_SIZE" => {
                one_d = first == "LUT_1D_SIZE";
                size = w.next().and_then(|v| v.parse().ok()).unwrap_or(0);
            }
            "DOMAIN_MIN" => lo = three().ok_or("bad DOMAIN_MIN")?,
            "DOMAIN_MAX" => hi = three().ok_or("bad DOMAIN_MAX")?,
            _ => {
                if let Ok(r) = first.parse::<f32>() {
                    let (g, b) = (w.next().and_then(|v| v.parse().ok()), w.next().and_then(|v| v.parse().ok()));
                    data.push([r, g.ok_or("bad LUT line")?, b.ok_or("bad LUT line")?, 1.0]);
                }
            }
        }
    }
    if one_d {
        return Err("1D LUTs aren't supported, use a 3D .cube file".into());
    }
    if lo != [0.0; 3] || hi != [1.0; 3] {
        return Err("LUTs with a custom input range aren't supported".into());
    }
    if !(2..=129).contains(&size) || data.len() != (size * size * size) as usize {
        return Err("the .cube file is incomplete".into());
    }
    Ok(Lut { name: name.into(), size, data })
}

#[cfg(test)]
mod tests {
    #[test]
    fn parses_cube() {
        let mut t = String::from("TITLE \"x\"\n# c\nLUT_3D_SIZE 2\n");
        (0..8).for_each(|i| t += &format!("{} {} {}\n", i & 1, i >> 1 & 1, i >> 2));
        let l = super::parse_cube("x", &t).unwrap();
        assert_eq!((l.size, l.data[1]), (2, [1.0, 0.0, 0.0, 1.0]));
        assert!(super::parse_cube("x", "LUT_3D_SIZE 3\n0 0 0").is_err());
    }
}
