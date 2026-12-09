//! Caras: encontrar caras en las fotos y agrupar las de la misma persona.
//! Todo dentro de la app, sin internet, y solo si el usuario lo activa.
//!
//! - Detección: YuNet (OpenCV Zoo, licencia MIT).
//! - Reconocimiento: SFace (OpenCV Zoo, licencia Apache-2.0). Da 128 números
//!   por cara; dos caras de la misma persona dan números parecidos.
//!
//! Las fotos no se tocan ni se copian: solo se guardan, en el catálogo, la
//! posición de cada cara y esos 128 números, y una miniatura pequeña de la cara.

use image::{DynamicImage, Rgb, RgbImage};
use tract_onnx::prelude::*;

static DETECTOR: &[u8] = include_bytes!("../models/face_detection_yunet_2023mar.onnx");
static RECOGNIZER: &[u8] = include_bytes!("../models/face_recognition_sface_2021dec.onnx");

type Plan = SimplePlan<TypedFact, Box<dyn TypedOp>, Graph<TypedFact, Box<dyn TypedOp>>>;

const DET_SIZE: u32 = 640;
/// Seguridad mínima para aceptar algo como cara.
pub const MIN_SCORE: f32 = 0.85;
/// Caras más pequeñas que esto (en píxeles de la foto reducida) no se reconocen bien.
pub const MIN_FACE_PX: f32 = 40.0;
/// Parecido mínimo (coseno) para decir que dos caras son de la misma persona.
pub const SAME_PERSON: f32 = 0.42;

/// Una cara encontrada en una foto.
#[derive(Debug, Clone)]
pub struct Face {
    /// Caja de la cara en proporción de la foto (0..1): x, y, ancho, alto.
    pub bbox: [f32; 4],
    pub score: f32,
    /// 128 números normalizados (longitud 1).
    pub embedding: Vec<f32>,
    /// Miniatura cuadrada de la cara, para mostrarla en «Personas».
    pub crop: RgbImage,
}

pub struct FaceEngine {
    det: Plan,
    rec: Plan,
}

fn load(bytes: &[u8], shape: [usize; 4]) -> crate::Result<Plan> {
    tract_onnx::onnx()
        .model_for_read(&mut std::io::Cursor::new(bytes))
        .and_then(|m| m.with_input_fact(0, f32::fact(shape).into()))
        .and_then(|m| m.into_optimized())
        .and_then(|m| m.into_runnable())
        .map_err(|e| crate::Error::Other(format!("No se pudo cargar el modelo de caras: {e}")))
}

fn terr(e: impl std::fmt::Display) -> crate::Error {
    crate::Error::Other(format!("Error al buscar caras: {e}"))
}

/// Abre una foto, la gira según su EXIF y la reduce para buscar caras.
pub fn open_for_faces(path: &std::path::Path) -> Option<DynamicImage> {
    let bytes = std::fs::read(path).ok()?;
    let meta = crate::metadata::read_meta(&bytes, "", std::time::SystemTime::UNIX_EPOCH);
    // JPEG: se decodifica ya reducido (mucho más rápido que entero).
    let img = match crate::thumbs::decode_jpeg_reduced(&bytes, 1600) {
        Some((img, _, _)) => img,
        None => image::ImageReader::new(std::io::Cursor::new(&bytes)).with_guessed_format().ok()?.decode().ok()?,
    };
    let img = crate::thumbs::apply_orientation(img, meta.orientation);
    Some(if img.width().max(img.height()) > 1600 { img.resize(1600, 1600, image::imageops::FilterType::Triangle) } else { img })
}

struct Det {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    score: f32,
    kps: [[f32; 2]; 5],
}

fn iou(a: &Det, b: &Det) -> f32 {
    let x1 = a.x.max(b.x);
    let y1 = a.y.max(b.y);
    let x2 = (a.x + a.w).min(b.x + b.w);
    let y2 = (a.y + a.h).min(b.y + b.h);
    let inter = (x2 - x1).max(0.0) * (y2 - y1).max(0.0);
    inter / (a.w * a.h + b.w * b.h - inter).max(1e-6)
}

/// Posición estándar de ojos, nariz y boca en una cara de 112×112.
const TEMPLATE: [[f32; 2]; 5] = [
    [38.2946, 51.6963],
    [73.5318, 51.5014],
    [56.0252, 71.7366],
    [41.5493, 92.3655],
    [70.7299, 92.2041],
];

/// Semejanza (giro + escala + desplazamiento) que lleva `src` a `dst` por mínimos cuadrados.
fn similarity(src: &[[f32; 2]; 5], dst: &[[f32; 2]; 5]) -> (f32, f32, f32, f32) {
    let n = 5.0;
    let (sx, sy) = src.iter().fold((0.0, 0.0), |a, p| (a.0 + p[0] / n, a.1 + p[1] / n));
    let (dx, dy) = dst.iter().fold((0.0, 0.0), |a, p| (a.0 + p[0] / n, a.1 + p[1] / n));
    let (mut a, mut b, mut var) = (0.0f32, 0.0f32, 0.0f32);
    for i in 0..5 {
        let (px, py) = (src[i][0] - sx, src[i][1] - sy);
        let (qx, qy) = (dst[i][0] - dx, dst[i][1] - dy);
        a += px * qx + py * qy;
        b += px * qy - py * qx;
        var += px * px + py * py;
    }
    let (c, s) = (a / var.max(1e-6), b / var.max(1e-6));
    // d = [c -s; s c]·p + t
    let tx = dx - (c * sx - s * sy);
    let ty = dy - (s * sx + c * sy);
    (c, s, tx, ty)
}

fn sample(img: &RgbImage, x: f32, y: f32) -> [f32; 3] {
    let (w, h) = img.dimensions();
    if x < 0.0 || y < 0.0 || x > (w - 1) as f32 || y > (h - 1) as f32 {
        return [0.0; 3];
    }
    let (x0, y0) = (x.floor() as u32, y.floor() as u32);
    let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
    let (fx, fy) = (x - x0 as f32, y - y0 as f32);
    let mut out = [0.0; 3];
    for c in 0..3 {
        let p = |xx, yy| img.get_pixel(xx, yy)[c] as f32;
        out[c] = p(x0, y0) * (1.0 - fx) * (1.0 - fy) + p(x1, y0) * fx * (1.0 - fy) + p(x0, y1) * (1.0 - fx) * fy + p(x1, y1) * fx * fy;
    }
    out
}

/// Recorta la cara enderezada a `size`×`size` (con `margin` extra alrededor).
fn align(img: &RgbImage, kps: &[[f32; 2]; 5], size: u32, margin: f32) -> RgbImage {
    let k = size as f32 / 112.0 / (1.0 + 2.0 * margin);
    let off = size as f32 * margin / (1.0 + 2.0 * margin);
    let dst: [[f32; 2]; 5] = TEMPLATE.map(|p| [p[0] * k + off, p[1] * k + off]);
    let (c, s, tx, ty) = similarity(kps, &dst);
    let det = (c * c + s * s).max(1e-9);
    RgbImage::from_fn(size, size, |u, v| {
        let (qx, qy) = (u as f32 - tx, v as f32 - ty);
        // inversa de [c -s; s c]
        let x = (c * qx + s * qy) / det;
        let y = (-s * qx + c * qy) / det;
        let p = sample(img, x, y);
        Rgb([p[0] as u8, p[1] as u8, p[2] as u8])
    })
}

impl FaceEngine {
    pub fn new() -> crate::Result<Self> {
        Ok(FaceEngine {
            det: load(DETECTOR, [1, 3, DET_SIZE as usize, DET_SIZE as usize])?,
            rec: load(RECOGNIZER, [1, 3, 112, 112])?,
        })
    }

    fn detect(&self, img: &RgbImage) -> crate::Result<Vec<Det>> {
        let (w, h) = img.dimensions();
        let scale = DET_SIZE as f32 / w.max(h) as f32;
        let (nw, nh) = (((w as f32 * scale).round() as u32).max(1), ((h as f32 * scale).round() as u32).max(1));
        let small = image::imageops::resize(img, nw, nh, image::imageops::FilterType::Triangle);
        // YuNet espera BGR de 0 a 255; el resto se rellena de negro.
        let input: Tensor = tract_ndarray::Array4::from_shape_fn((1, 3, DET_SIZE as usize, DET_SIZE as usize), |(_, c, y, x)| {
            if (x as u32) < nw && (y as u32) < nh {
                small.get_pixel(x as u32, y as u32)[2 - c] as f32
            } else {
                0.0
            }
        })
        .into();
        let out = self.det.run(tvec!(input.into())).map_err(terr)?;
        let view = |i: usize| -> crate::Result<Vec<f32>> {
            Ok(out[i].to_array_view::<f32>().map_err(terr)?.iter().copied().collect())
        };
        let mut dets = Vec::new();
        for (i, stride) in [8usize, 16, 32].into_iter().enumerate() {
            let (cls, obj, bbox, kps) = (view(i)?, view(i + 3)?, view(i + 6)?, view(i + 9)?);
            let cols = DET_SIZE as usize / stride;
            let n = cls.len().min(obj.len()).min(bbox.len() / 4).min(kps.len() / 10);
            for idx in 0..n {
                let score = (cls[idx].clamp(0.0, 1.0) * obj[idx].clamp(0.0, 1.0)).sqrt();
                if score < MIN_SCORE {
                    continue;
                }
                let (r, c) = ((idx / cols) as f32, (idx % cols) as f32);
                let st = stride as f32;
                let cx = (c + bbox[idx * 4]) * st;
                let cy = (r + bbox[idx * 4 + 1]) * st;
                let bw = bbox[idx * 4 + 2].exp() * st;
                let bh = bbox[idx * 4 + 3].exp() * st;
                let mut k = [[0.0; 2]; 5];
                for j in 0..5 {
                    k[j] = [(kps[idx * 10 + 2 * j] + c) * st / scale, (kps[idx * 10 + 2 * j + 1] + r) * st / scale];
                }
                dets.push(Det { x: (cx - bw / 2.0) / scale, y: (cy - bh / 2.0) / scale, w: bw / scale, h: bh / scale, score, kps: k });
            }
        }
        // Quitar cajas repetidas sobre la misma cara.
        dets.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
        let mut keep: Vec<Det> = Vec::new();
        for d in dets {
            if keep.iter().all(|k| iou(k, &d) < 0.3) {
                keep.push(d);
            }
        }
        Ok(keep)
    }

    fn embed(&self, face112: &RgbImage) -> crate::Result<Vec<f32>> {
        // SFace espera RGB de 0 a 255.
        let input: Tensor = tract_ndarray::Array4::from_shape_fn((1, 3, 112, 112), |(_, c, y, x)| face112.get_pixel(x as u32, y as u32)[c] as f32).into();
        let out = self.rec.run(tvec!(input.into())).map_err(terr)?;
        let v: Vec<f32> = out[0].to_array_view::<f32>().map_err(terr)?.iter().copied().collect();
        Ok(normalize(v))
    }

    /// Las caras de una foto (ya girada), con sus números para compararlas.
    pub fn faces(&self, img: &DynamicImage) -> crate::Result<Vec<Face>> {
        let rgb = img.to_rgb8();
        let (w, h) = (rgb.width() as f32, rgb.height() as f32);
        let mut out = Vec::new();
        for d in self.detect(&rgb)?.into_iter().take(30) {
            if d.w.min(d.h) < MIN_FACE_PX {
                continue;
            }
            let aligned = align(&rgb, &d.kps, 112, 0.0);
            let embedding = self.embed(&aligned)?;
            let crop = align(&rgb, &d.kps, 160, 0.25);
            let bx = d.x.max(0.0);
            let by = d.y.max(0.0);
            out.push(Face {
                bbox: [bx / w, by / h, (d.w.min(w - bx)) / w, (d.h.min(h - by)) / h],
                score: d.score,
                embedding,
                crop,
            });
        }
        Ok(out)
    }
}

pub fn normalize(mut v: Vec<f32>) -> Vec<f32> {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-9);
    v.iter_mut().for_each(|x| *x /= n);
    v
}

pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

pub fn to_blob(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

pub fn from_blob(b: &[u8]) -> Vec<f32> {
    b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

/// Reparte las caras nuevas entre las personas ya conocidas, o crea una persona
/// nueva si la cara no se parece a ninguna.
///
/// Las personas y las mascotas (gatos y perros) se agrupan por separado: cada
/// una con sus propios números y su propio parecido mínimo.
pub struct Clusterer {
    /// persona → suma de los números de sus caras (la media, sin normalizar).
    sums: std::collections::HashMap<i64, Vec<f32>>,
    pets: bool,
    threshold: f32,
}

impl Clusterer {
    /// Personas (caras).
    pub fn load(cat: &crate::catalog::Catalog) -> crate::Result<Self> {
        Self::load_group(cat, false)
    }

    /// Mascotas: gatos y perros juntos (si el detector confunde uno, el parecido
    /// lo lleva igualmente con el mismo animal).
    pub fn load_pets(cat: &crate::catalog::Catalog) -> crate::Result<Self> {
        Self::load_group(cat, true)
    }

    fn load_group(cat: &crate::catalog::Catalog, pets: bool) -> crate::Result<Self> {
        let mut sums: std::collections::HashMap<i64, Vec<f32>> = std::collections::HashMap::new();
        for (p, e) in cat.assigned_faces_of(pets)? {
            let s = sums.entry(p).or_insert_with(|| vec![0.0; e.len()]);
            if s.len() != e.len() {
                continue;
            }
            s.iter_mut().zip(&e).for_each(|(a, b)| *a += b);
        }
        Ok(Clusterer { sums, pets, threshold: if pets { crate::pets::SAME_PET } else { SAME_PERSON } })
    }

    /// La persona más parecida a esta cara, si se parece lo suficiente.
    pub fn best(&self, emb: &[f32]) -> Option<(i64, f32)> {
        self.sums
            .iter()
            .filter(|(_, s)| s.len() == emb.len())
            .map(|(p, s)| (*p, cosine(&normalize(s.clone()), emb)))
            .filter(|(_, sim)| *sim >= self.threshold)
            .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
    }

    pub fn assign(&mut self, cat: &crate::catalog::Catalog, face_id: i64, emb: &[f32]) -> crate::Result<i64> {
        self.assign_kind(cat, face_id, emb, 0)
    }

    /// Como [`Clusterer::assign`]; `kind` (0 persona, 1 gato, 2 perro) es lo que
    /// será la persona si hay que crear una nueva.
    pub fn assign_kind(&mut self, cat: &crate::catalog::Catalog, face_id: i64, emb: &[f32], kind: u8) -> crate::Result<i64> {
        debug_assert_eq!(self.pets, kind > 0);
        let person = match self.best(emb) {
            Some((p, _)) => p,
            None => cat.new_person_kind(kind)?,
        };
        cat.set_face_person(face_id, person)?;
        let s = self.sums.entry(person).or_insert_with(|| vec![0.0; emb.len()]);
        s.iter_mut().zip(emb).for_each(|(a, b)| *a += b);
        Ok(person)
    }
}
