//! Fecha y lugar de grabación guardados dentro de vídeos MP4/MOV/3GP.
//! Solo se lee la parte `moov` (unos KB), no el vídeo entero.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use chrono::{DateTime, Local};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct VideoMeta {
    pub taken_at: Option<String>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
}

/// Segundos entre 1904-01-01 (origen de MP4) y 1970-01-01.
const MP4_EPOCH: i64 = 2_082_844_800;
const MAX_MOOV: u64 = 64 * 1024 * 1024;

pub fn read(path: &Path) -> Option<VideoMeta> {
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let mut pos = 0u64;
    for _ in 0..64 {
        if pos + 8 > len {
            return None;
        }
        f.seek(SeekFrom::Start(pos)).ok()?;
        let mut h = [0u8; 16];
        f.read_exact(&mut h[..8]).ok()?;
        let mut size = u32::from_be_bytes([h[0], h[1], h[2], h[3]]) as u64;
        let mut header = 8;
        if size == 1 {
            f.read_exact(&mut h[8..16]).ok()?;
            size = u64::from_be_bytes(h[8..16].try_into().ok()?);
            header = 16;
        } else if size == 0 {
            size = len - pos;
        }
        if size < header {
            return None;
        }
        if &h[4..8] == b"moov" {
            let body = size - header;
            if body > MAX_MOOV {
                return None;
            }
            let mut buf = vec![0u8; body as usize];
            f.read_exact(&mut buf).ok()?;
            return Some(parse_moov(&buf));
        }
        pos += size;
    }
    None
}

pub fn parse_moov(moov: &[u8]) -> VideoMeta {
    let mut m = VideoMeta::default();
    if let Some(i) = find(moov, b"mvhd") {
        let b = &moov[i + 4..];
        let secs = match b.first() {
            Some(0) if b.len() >= 8 => Some(u32::from_be_bytes(b[4..8].try_into().unwrap()) as i64),
            Some(1) if b.len() >= 12 => i64::try_from(u64::from_be_bytes(b[4..12].try_into().unwrap())).ok(),
            _ => None,
        };
        if let Some(s) = secs.filter(|s| *s > MP4_EPOCH) {
            // Fechas imposibles (relojes sin poner: 1970, o futuro lejano) se ignoran.
            let unix = s - MP4_EPOCH;
            if (315_532_800..4_102_444_800).contains(&unix) {
                if let Some(utc) = DateTime::from_timestamp(unix, 0) {
                    let local: DateTime<Local> = utc.into();
                    m.taken_at = Some(local.naive_local().format("%Y-%m-%dT%H:%M:%S").to_string());
                }
            }
        }
    }
    // Lugar en formato ISO 6709 («+46.1234+012.2345/»): Android lo guarda en
    // `©xyz`, el iPhone en la clave `com.apple.quicktime.location.ISO6709`.
    let text = find(moov, b"\xA9xyz")
        .map(|i| &moov[(i + 8).min(moov.len())..])
        .or_else(|| {
            find(moov, b"location.ISO6709").and_then(|k| {
                // El valor va en el bloque `data` que viene después de las claves.
                let after = &moov[k..];
                let mut search = after;
                while let Some(d) = find(search, b"data") {
                    let v = &search[(d + 12).min(search.len())..];
                    if matches!(v.first(), Some(b'+') | Some(b'-')) {
                        return Some(v);
                    }
                    search = &search[d + 4..];
                }
                None
            })
        });
    if let Some((lat, lon)) = text.and_then(parse_iso6709) {
        m.lat = Some(lat);
        m.lon = Some(lon);
    }
    m
}

fn parse_iso6709(b: &[u8]) -> Option<(f64, f64)> {
    let s: String = b.iter().take(40).take_while(|c| c.is_ascii_graphic()).map(|&c| c as char).collect();
    let bytes = s.as_bytes();
    if !matches!(bytes.first(), Some(b'+') | Some(b'-')) {
        return None;
    }
    let second = bytes[1..].iter().position(|c| *c == b'+' || *c == b'-')? + 1;
    let lat: f64 = s[..second].parse().ok()?;
    let rest = &s[second..];
    let end = rest[1..].find(['+', '-', '/']).map(|i| i + 1).unwrap_or(rest.len());
    let lon: f64 = rest[..end].parse().ok()?;
    if (lat == 0.0 && lon == 0.0) || lat.abs() > 90.0 || lon.abs() > 180.0 {
        return None;
    }
    Some((lat, lon))
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fbox(name: &[u8], body: &[u8]) -> Vec<u8> {
        let mut v = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        v.extend(name);
        v.extend(body);
        v
    }

    fn sample(unix: i64) -> Vec<u8> {
        let mut mvhd = vec![0u8, 0, 0, 0];
        mvhd.extend(((unix + MP4_EPOCH) as u32).to_be_bytes());
        mvhd.extend([0u8; 92]);
        let mut xyz = vec![0u8, 18, 0x15, 0xC7];
        xyz.extend(b"+46.1400+012.2167/");
        let udta = fbox(b"udta", &fbox(b"\xA9xyz", &xyz));
        let mut moov_body = fbox(b"mvhd", &mvhd);
        moov_body.extend(udta);
        let mut file = fbox(b"ftyp", b"isom\0\0\0\0isommp41");
        file.extend(fbox(b"mdat", &[0u8; 5000]));
        file.extend(fbox(b"moov", &moov_body));
        file
    }

    #[test]
    fn fecha_y_lugar_del_video() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("v.mp4");
        std::fs::write(&p, sample(1_723_456_789)).unwrap();
        let m = read(&p).unwrap();
        let expected: DateTime<Local> = DateTime::from_timestamp(1_723_456_789, 0).unwrap().into();
        assert_eq!(m.taken_at.unwrap(), expected.naive_local().format("%Y-%m-%dT%H:%M:%S").to_string());
        assert!((m.lat.unwrap() - 46.14).abs() < 1e-6);
        assert!((m.lon.unwrap() - 12.2167).abs() < 1e-6);
    }

    #[test]
    fn video_sin_fecha() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("v.mp4");
        std::fs::write(&p, sample(0)).unwrap();
        assert_eq!(read(&p).unwrap().taken_at, None);
    }
}
