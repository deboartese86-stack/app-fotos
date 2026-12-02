//! Lugares y álbumes virtuales por viaje.
//!
//! - El nombre del lugar se obtiene **sin conexión** con la base abierta de
//!   GeoNames (ciudades y pueblos de más de 1000 habitantes, CC BY 4.0) que va
//!   incluida en la app.
//! - Las fotos con GPS cercano y tomadas seguidas forman un álbum virtual,
//!   p. ej. «Belluno · 12–14 agosto 2025». Visitas al mismo sitio en fechas
//!   alejadas dan álbumes distintos.
//! - Una foto sin GPS nunca recibe un lugar inventado: como mucho se sugiere
//!   añadirla a un álbum y el usuario decide.

use std::collections::HashMap;
use std::sync::OnceLock;

use chrono::{Datelike, NaiveDateTime};
use reverse_geocoder::ReverseGeocoder;

use crate::catalog::Catalog;
use crate::Result;

/// Fotos separadas por más tiempo que esto son otra visita.
pub const GAP_HOURS: i64 = 36;
/// Fotos más lejos que esto del centro del álbum son otro lugar.
pub const RADIUS_KM: f64 = 30.0;
/// Una foto sin GPS se sugiere si sus vecinas con GPS (del mismo álbum) están
/// a menos de este intervalo entre sí.
pub const SUGGEST_MAX_GAP_HOURS: i64 = 6;

#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub name: String,
    pub region: String,
    pub cc: String,
}

fn geocoder() -> &'static ReverseGeocoder {
    static G: OnceLock<ReverseGeocoder> = OnceLock::new();
    G.get_or_init(ReverseGeocoder::new)
}

/// Ciudad o pueblo más cercano. Si está muy lejos (mar, montaña), la región.
pub fn place_for(lat: f64, lon: f64) -> Option<Place> {
    let r = geocoder().search((lat, lon));
    let km = r.distance.sqrt() * 6371.0;
    let rec = r.record;
    if km <= 25.0 {
        Some(Place { name: rec.name.clone(), region: rec.admin1.clone(), cc: rec.cc.clone() })
    } else if !rec.admin1.is_empty() && km <= 150.0 {
        Some(Place { name: rec.admin1.clone(), region: rec.admin1.clone(), cc: rec.cc.clone() })
    } else {
        None
    }
}

pub fn distance_km(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (la1, lo1, la2, lo2) = (a.0.to_radians(), a.1.to_radians(), b.0.to_radians(), b.1.to_radians());
    let h = ((la2 - la1) / 2.0).sin().powi(2) + la1.cos() * la2.cos() * ((lo2 - lo1) / 2.0).sin().powi(2);
    2.0 * 6371.0 * h.sqrt().asin()
}

const MESES: [&str; 12] = [
    "enero", "febrero", "marzo", "abril", "mayo", "junio", "julio", "agosto", "septiembre",
    "octubre", "noviembre", "diciembre",
];

fn parse(d: &str) -> Option<NaiveDateTime> {
    NaiveDateTime::parse_from_str(&d[..d.len().min(19)], "%Y-%m-%dT%H:%M:%S").ok()
}

/// «12–14 agosto 2025», «30 julio – 2 agosto 2025», «12 agosto 2025»,
/// «30 diciembre 2024 – 2 enero 2025».
pub fn date_range_es(start: &str, end: &str) -> String {
    let (Some(a), Some(b)) = (parse(start), parse(end)) else { return String::new() };
    let m = |d: &NaiveDateTime| MESES[d.month0() as usize];
    if a.date() == b.date() {
        format!("{} {} {}", a.day(), m(&a), a.year())
    } else if a.year() != b.year() {
        format!("{} {} {} – {} {} {}", a.day(), m(&a), a.year(), b.day(), m(&b), b.year())
    } else if a.month() != b.month() {
        format!("{} {} – {} {} {}", a.day(), m(&a), b.day(), m(&b), b.year())
    } else {
        format!("{}–{} {} {}", a.day(), b.day(), m(&a), a.year())
    }
}

/// Nombre automático de un álbum: lugar más frecuente + fechas.
pub fn auto_name(places: &[String], start: &str, end: &str) -> String {
    let mut count: HashMap<&str, usize> = HashMap::new();
    for p in places.iter().filter(|p| !p.is_empty()) {
        *count.entry(p.as_str()).or_default() += 1;
    }
    let mut best: Vec<(&str, usize)> = count.into_iter().collect();
    best.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    let place = best.first().map(|b| b.0).unwrap_or("Lugar sin nombre");
    format!("{place} · {}", date_range_es(start, end))
}

struct Cluster {
    album_id: Option<i64>,
    start: NaiveDateTime,
    end: NaiveDateTime,
    sum: (f64, f64),
    n: f64,
    new_members: Vec<i64>,
}

impl Cluster {
    fn centroid(&self) -> (f64, f64) {
        (self.sum.0 / self.n, self.sum.1 / self.n)
    }
    fn fits(&self, t: NaiveDateTime, pos: (f64, f64)) -> bool {
        let gap = chrono::Duration::hours(GAP_HOURS);
        t >= self.start - gap && t <= self.end + gap && distance_km(self.centroid(), pos) <= RADIUS_KM
    }
    fn add(&mut self, id: i64, t: NaiveDateTime, pos: (f64, f64)) {
        self.start = self.start.min(t);
        self.end = self.end.max(t);
        self.sum.0 += pos.0;
        self.sum.1 += pos.1;
        self.n += 1.0;
        self.new_members.push(id);
    }
}

/// Pone nombre de lugar a las fotos con GPS que aún no lo tienen y asigna las
/// fotos con GPS que no están en ningún álbum (a uno existente o a uno nuevo).
/// Respeta los cambios del usuario: no deshace renombrados, divisiones ni uniones.
/// Devuelve cuántos álbumes nuevos se han creado.
pub fn update_albums(cat: &Catalog) -> Result<usize> {
    for (id, lat, lon) in cat.photos_without_place()? {
        let p = place_for(lat, lon);
        cat.set_place(id, p.as_ref())?;
    }

    let mut clusters: Vec<Cluster> = Vec::new();
    for a in cat.album_gps_stats()? {
        if let (Some(s), Some(e)) = (parse(&a.start), parse(&a.end)) {
            clusters.push(Cluster {
                album_id: Some(a.id),
                start: s,
                end: e,
                sum: (a.lat_sum, a.lon_sum),
                n: a.n as f64,
                new_members: vec![],
            });
        }
    }

    for (id, date, lat, lon) in cat.unassigned_gps_photos()? {
        let Some(t) = parse(&date) else { continue };
        let pos = (lat, lon);
        // El álbum compatible más cercano en el tiempo.
        let best = clusters
            .iter_mut()
            .filter(|c| c.fits(t, pos))
            .min_by_key(|c| {
                if t < c.start { (c.start - t).num_seconds() } else if t > c.end { (t - c.end).num_seconds() } else { 0 }
            });
        match best {
            Some(c) => c.add(id, t, pos),
            None => {
                let mut c = Cluster { album_id: None, start: t, end: t, sum: (0.0, 0.0), n: 0.0, new_members: vec![] };
                c.add(id, t, pos);
                clusters.push(c);
            }
        }
    }

    let mut created = 0;
    for c in clusters.into_iter().filter(|c| !c.new_members.is_empty()) {
        let album = match c.album_id {
            Some(a) => a,
            None => {
                created += 1;
                cat.create_album("")?
            }
        };
        for pid in &c.new_members {
            cat.add_to_album(album, *pid, "gps")?;
        }
        cat.refresh_album_name(album)?;
    }
    Ok(created)
}

/// Fotos sin GPS que quedan entre dos fotos del mismo álbum tomadas con poco
/// intervalo: se **sugieren** (el usuario confirma o descarta).
pub fn suggestions(cat: &Catalog) -> Result<Vec<(i64, i64)>> {
    // (fecha, id foto, álbum o None si no tiene GPS)
    let mut seq = cat.dated_photos_with_album()?;
    seq.sort_by(|a, b| a.0.cmp(&b.0));
    let rejected = cat.rejected_suggestions()?;
    let mut out = Vec::new();
    let max = chrono::Duration::hours(SUGGEST_MAX_GAP_HOURS);
    for i in 0..seq.len() {
        let (ref date, pid, ref info) = seq[i];
        // Solo fotos sin GPS y que no estén ya en un álbum.
        if info.has_gps || info.album.is_some() {
            continue;
        }
        let prev = seq[..i].iter().rev().find(|x| x.2.has_gps);
        let next = seq[i + 1..].iter().find(|x| x.2.has_gps);
        let (Some(p), Some(n)) = (prev, next) else { continue };
        let (Some(pa), Some(na)) = (p.2.album, n.2.album) else { continue };
        if pa != na || rejected.contains(&(pa, pid)) {
            continue;
        }
        let (Some(tp), Some(tn), Some(_t)) = (parse(&p.0), parse(&n.0), parse(date)) else { continue };
        if tn - tp <= max {
            out.push((pa, pid));
        }
    }
    Ok(out)
}

/// Información mínima para calcular sugerencias.
#[derive(Debug, Clone)]
pub struct SeqInfo {
    pub has_gps: bool,
    pub album: Option<i64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nombre_de_lugar_sin_conexion() {
        let p = place_for(46.1407, 12.2165).unwrap();
        assert_eq!(p.name, "Belluno");
        assert_eq!(p.cc, "IT");
    }

    #[test]
    fn rangos_de_fechas() {
        assert_eq!(date_range_es("2025-08-12T10:00:00", "2025-08-14T18:00:00"), "12–14 agosto 2025");
        assert_eq!(date_range_es("2025-08-12T10:00:00", "2025-08-12T18:00:00"), "12 agosto 2025");
        assert_eq!(date_range_es("2025-07-30T10:00:00", "2025-08-02T18:00:00"), "30 julio – 2 agosto 2025");
        assert_eq!(
            date_range_es("2024-12-30T10:00:00", "2025-01-02T18:00:00"),
            "30 diciembre 2024 – 2 enero 2025"
        );
    }
}
