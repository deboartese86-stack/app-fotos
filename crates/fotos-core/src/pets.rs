//! Mascotas: encontrar gatos y perros en las fotos y juntar las del mismo animal,
//! para que salgan en «Personas» igual que las personas. Todo dentro de la app,
//! sin internet, y solo si el usuario activa «Personas».
//!
//! - Detección: NanoDet-Plus (OpenCV Zoo, licencia Apache-2.0), entrenado con
//!   COCO: entre sus 80 clases están «gato» y «perro».
//! - Parecido: MobileNetV2 (el mismo modelo que ya usa la búsqueda por
//!   contenido). Da 1280 números por animal; dos fotos del mismo animal dan
//!   números parecidos (color, manchas, raza, forma). No distingue tan bien como
//!   las caras de personas: dos gatos casi idénticos pueden salir juntos, y el
//!   usuario puede separarlos con «Mover a otra persona».
//!
//! Las fotos no se tocan ni se copian: solo se guarda en el catálogo dónde está
//! el animal y esos números, y una miniatura pequeña del animal.

use image::{DynamicImage, RgbImage};
use tract_onnx::prelude::*;

static DETECTOR: &[u8] = include_bytes!("../models/object_detection_nanodet_2022nov.onnx");
static DESCRIBER: &[u8] = include_bytes!("../models/mobilenetv2-12.onnx");

type Plan = SimplePlan<TypedFact, Box<dyn TypedOp>, Graph<TypedFact, Box<dyn TypedOp>>>;

const DET_SIZE: usize = 416;
const COCO_CAT: usize = 15;
const COCO_DOG: usize = 16;
/// Seguridad mínima del detector para aceptar algo como gato o perro.
pub const MIN_SCORE: f32 = 0.45;
/// Animales más pequeños que esto (en píxeles de la foto reducida) se ignoran.
pub const MIN_PET_PX: f32 = 48.0;
/// Parecido mínimo (coseno) para decir que dos fotos son del mismo animal.
pub const SAME_PET: f32 = 0.78;

/// Qué es: lo mismo que la columna `kind` de caras y personas.
pub const KIND_CAT: u8 = 1;
pub const KIND_DOG: u8 = 2;

/// Un gato o un perro encontrado en una foto.
#[derive(Debug, Clone)]
pub struct Pet {
    /// [`KIND_CAT`] o [`KIND_DOG`].
    pub kind: u8,
    /// Caja en proporción de la foto (0..1): x, y, ancho, alto.
    pub bbox: [f32; 4],
    pub score: f32,
    /// 1280 números normalizados (longitud 1).
    pub embedding: Vec<f32>,
    /// Miniatura cuadrada del animal, para mostrarla en «Personas».
    pub crop: RgbImage,
}

pub struct PetEngine {
    det: Plan,
    desc: Plan,
}

fn terr(e: impl std::fmt::Display) -> crate::Error {
    crate::Error::Other(format!("Error al buscar mascotas: {e}"))
}

struct Det {
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    score: f32,
    cat: f32,
    dog: f32,
}

fn iou(a: &Det, b: &Det) -> f32 {
    let w = (a.x2.min(b.x2) - a.x1.max(b.x1)).max(0.0);
    let h = (a.y2.min(b.y2) - a.y1.max(b.y1)).max(0.0);
    let inter = w * h;
    inter / ((a.x2 - a.x1) * (a.y2 - a.y1) + (b.x2 - b.x1) * (b.y2 - b.y1) - inter).max(1e-6)
}

/// Qué parte de la caja más pequeña queda dentro de la otra (la cabeza
/// dentro del cuerpo del mismo perro, por ejemplo).
fn inside(a: &Det, b: &Det) -> f32 {
    let w = (a.x2.min(b.x2) - a.x1.max(b.x1)).max(0.0);
    let h = (a.y2.min(b.y2) - a.y1.max(b.y1)).max(0.0);
    let small = ((a.x2 - a.x1) * (a.y2 - a.y1)).min((b.x2 - b.x1) * (b.y2 - b.y1));
    w * h / small.max(1e-6)
}

impl PetEngine {
    pub fn new() -> crate::Result<Self> {
        let det = tract_onnx::onnx()
            .model_for_read(&mut std::io::Cursor::new(DETECTOR))
            .and_then(|m| m.with_input_fact(0, f32::fact([1, 3, DET_SIZE, DET_SIZE]).into()))
            .and_then(|m| m.into_optimized())
            .and_then(|m| m.into_runnable())
            .map_err(|e| crate::Error::Other(format!("No se pudo cargar el modelo de mascotas: {e:?}")))?;
        // MobileNetV2 con dos salidas: las 1000 clases y, justo antes, los 1280 números.
        let desc = tract_onnx::onnx()
            .model_for_read(&mut std::io::Cursor::new(DESCRIBER))
            .and_then(|mut m| {
                m.set_output_names(["output", "472"])?;
                Ok(m)
            })
            .and_then(|m| m.with_input_fact(0, f32::fact([1, 3, 224, 224]).into()))
            .and_then(|m| m.into_optimized())
            .and_then(|m| m.into_runnable())
            .map_err(|e| crate::Error::Other(format!("No se pudo cargar el modelo de mascotas: {e:?}")))?;
        Ok(PetEngine { det, desc })
    }

    fn detect(&self, img: &RgbImage) -> crate::Result<Vec<Det>> {
        let (w, h) = img.dimensions();
        let scale = DET_SIZE as f32 / w.max(h) as f32;
        let (nw, nh) = (((w as f32 * scale).round() as u32).clamp(1, DET_SIZE as u32), ((h as f32 * scale).round() as u32).clamp(1, DET_SIZE as u32));
        let small = image::imageops::resize(img, nw, nh, image::imageops::FilterType::Triangle);
        // NanoDet espera BGR normalizado; el resto se rellena de negro.
        const MEAN: [f32; 3] = [103.53, 116.28, 123.675];
        const STD: [f32; 3] = [57.375, 57.12, 58.395];
        let input: Tensor = tract_ndarray::Array4::from_shape_fn((1, 3, DET_SIZE, DET_SIZE), |(_, c, y, x)| {
            let v = if (x as u32) < nw && (y as u32) < nh { small.get_pixel(x as u32, y as u32)[2 - c] as f32 } else { 0.0 };
            (v - MEAN[c]) / STD[c]
        })
        .into();
        let out = self.det.run(tvec!(input.into())).map_err(terr)?;
        let view = |i: usize| -> crate::Result<Vec<f32>> { Ok(out[i].to_array_view::<f32>().map_err(terr)?.iter().copied().collect()) };
        let mut dets = Vec::new();
        for (i, stride) in [8usize, 16, 32].into_iter().enumerate() {
            let (cls, reg) = (view(i)?, view(i + 3)?);
            let cols = DET_SIZE / stride;
            let n = (cls.len() / 80).min(reg.len() / 32);
            for idx in 0..n {
                let (cat, dog) = (cls[idx * 80 + COCO_CAT], cls[idx * 80 + COCO_DOG]);
                let score = cat.max(dog);
                if score < MIN_SCORE {
                    continue;
                }
                let st = stride as f32;
                let cx = (idx % cols) as f32 * st + 0.5 * (st - 1.0);
                let cy = (idx / cols) as f32 * st + 0.5 * (st - 1.0);
                // Cada lado: reparto de 8 valores → distancia esperada.
                let mut d = [0.0f32; 4];
                for (s, dist) in d.iter_mut().enumerate() {
                    let v = &reg[idx * 32 + s * 8..idx * 32 + s * 8 + 8];
                    let m = v.iter().cloned().fold(f32::MIN, f32::max);
                    let e: Vec<f32> = v.iter().map(|x| (x - m).exp()).collect();
                    let sum: f32 = e.iter().sum();
                    *dist = e.iter().enumerate().map(|(k, p)| k as f32 * p).sum::<f32>() / sum * st;
                }
                let lim = |v: f32| v.clamp(0.0, DET_SIZE as f32) / scale;
                dets.push(Det { x1: lim(cx - d[0]), y1: lim(cy - d[1]), x2: lim(cx + d[2]), y2: lim(cy + d[3]), score, cat, dog });
            }
        }
        // Quitar cajas repetidas sobre el mismo animal (guardando la mejor
        // puntuación de gato y de perro de las que se quitan).
        dets.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
        let mut keep: Vec<Det> = Vec::new();
        for d in dets {
            match keep.iter_mut().find(|k| iou(k, &d) >= 0.5 || inside(k, &d) >= 0.8) {
                Some(k) => {
                    k.cat = k.cat.max(d.cat);
                    k.dog = k.dog.max(d.dog);
                }
                None => keep.push(d),
            }
        }
        Ok(keep)
    }

    /// Números del animal y probabilidad de perro y de gato según MobileNetV2.
    fn describe(&self, crop: &RgbImage) -> crate::Result<(Vec<f32>, f32, f32)> {
        let rgb = image::imageops::resize(crop, 224, 224, image::imageops::FilterType::Triangle);
        const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
        const STD: [f32; 3] = [0.229, 0.224, 0.225];
        let input: Tensor = tract_ndarray::Array4::from_shape_fn((1, 3, 224, 224), |(_, c, y, x)| {
            (rgb.get_pixel(x as u32, y as u32)[c] as f32 / 255.0 - MEAN[c]) / STD[c]
        })
        .into();
        let out = self.desc.run(tvec!(input.into())).map_err(terr)?;
        let logits: Vec<f32> = out[0].to_array_view::<f32>().map_err(terr)?.iter().copied().collect();
        let feat: Vec<f32> = out[1].to_array_view::<f32>().map_err(terr)?.iter().copied().collect();
        let max = logits.iter().cloned().fold(f32::MIN, f32::max);
        let exps: Vec<f32> = logits.iter().map(|x| (x - max).exp()).collect();
        let sum: f32 = exps.iter().sum::<f32>().max(1e-9);
        let range = |a: usize, b: usize| exps.get(a..b).map(|s| s.iter().sum::<f32>() / sum).unwrap_or(0.0);
        // ImageNet: 151–268 razas de perro; 281–293 gatos y felinos.
        Ok((crate::faces::normalize(feat), range(151, 269), range(281, 294)))
    }

    /// Los gatos y perros de una foto (ya girada).
    pub fn pets(&self, img: &DynamicImage) -> crate::Result<Vec<Pet>> {
        let rgb = img.to_rgb8();
        let (w, h) = (rgb.width() as f32, rgb.height() as f32);
        let mut out = Vec::new();
        for d in self.detect(&rgb)?.into_iter().take(10) {
            let (bw, bh) = (d.x2 - d.x1, d.y2 - d.y1);
            if bw.min(bh) < MIN_PET_PX {
                continue;
            }
            let crop = square_crop(&rgb, &d, 0.1);
            let (embedding, p_dog, p_cat) = self.describe(&crop)?;
            // Si el detector duda poco, manda él; MobileNetV2 ayuda a decidir
            // gato o perro y a descartar lo que no parece un animal.
            if d.score < 0.6 && p_dog + p_cat < 0.15 {
                continue;
            }
            let kind = if (d.dog - d.cat) + (p_dog - p_cat) > 0.0 { KIND_DOG } else { KIND_CAT };
            // Dos cajas que se tocan y se parecen mucho son el mismo animal visto
            // a trozos (la cabeza y el cuerpo): se queda la primera, la más segura.
            let bbox = [d.x1 / w, d.y1 / h, bw / w, bh / h];
            if out.iter().any(|p: &Pet| overlap(&p.bbox, &bbox) > 0.2 && crate::faces::cosine(&p.embedding, &embedding) >= 0.85) {
                continue;
            }
            let thumb = image::imageops::resize(&square_crop(&rgb, &d, 0.15), 160, 160, image::imageops::FilterType::Triangle);
            out.push(Pet { kind, bbox, score: d.score, embedding, crop: thumb });
        }
        Ok(out)
    }
}

/// Parte común de dos cajas (x, y, ancho, alto) respecto a la más pequeña.
fn overlap(a: &[f32; 4], b: &[f32; 4]) -> f32 {
    let w = ((a[0] + a[2]).min(b[0] + b[2]) - a[0].max(b[0])).max(0.0);
    let h = ((a[1] + a[3]).min(b[1] + b[3]) - a[1].max(b[1])).max(0.0);
    w * h / (a[2] * a[3]).min(b[2] * b[3]).max(1e-9)
}

/// Recorte cuadrado alrededor del animal, con `margin` extra por cada lado.
fn square_crop(img: &RgbImage, d: &Det, margin: f32) -> RgbImage {
    let (w, h) = (img.width() as f32, img.height() as f32);
    let side = ((d.x2 - d.x1).max(d.y2 - d.y1) * (1.0 + 2.0 * margin)).min(w.min(h)).max(1.0);
    let cx = ((d.x1 + d.x2) / 2.0).clamp(side / 2.0, w - side / 2.0);
    let cy = ((d.y1 + d.y2) / 2.0).clamp(side / 2.0, h - side / 2.0);
    let (x, y) = ((cx - side / 2.0).max(0.0) as u32, (cy - side / 2.0).max(0.0) as u32);
    let s = (side as u32).min(img.width() - x).min(img.height() - y).max(1);
    image::imageops::crop_imm(img, x, y, s, s).to_image()
}
