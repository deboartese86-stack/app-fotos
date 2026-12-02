//! Qué sale en cada foto (gato, perro, playa…), sin internet.
//!
//! Usa MobileNetV2 (ONNX Model Zoo, licencia Apache-2.0), un modelo pequeño de
//! reconocimiento de imágenes entrenado con las 1000 clases de ImageNet. Se
//! ejecuta dentro de la app con `tract` (Rust puro), así funciona igual en
//! Windows y en Android. Se analiza la miniatura, no el original.

use image::DynamicImage;
use tract_onnx::prelude::*;

static MODEL: &[u8] = include_bytes!("../models/mobilenetv2-12.onnx");

type Plan = SimplePlan<TypedFact, Box<dyn TypedOp>, Graph<TypedFact, Box<dyn TypedOp>>>;

pub struct Tagger {
    plan: Plan,
}

/// Probabilidad mínima para guardar una etiqueta.
pub const MIN_SCORE: f32 = 0.08;

impl Tagger {
    pub fn new() -> crate::Result<Self> {
        let plan = tract_onnx::onnx()
            .model_for_read(&mut std::io::Cursor::new(MODEL))
            .and_then(|m| m.with_input_fact(0, f32::fact([1, 3, 224, 224]).into()))
            .and_then(|m| m.into_optimized())
            .and_then(|m| m.into_runnable())
            .map_err(|e| crate::Error::Other(format!("No se pudo cargar el modelo: {e}")))?;
        Ok(Tagger { plan })
    }

    /// Las clases más probables (índice de ImageNet y probabilidad), de mayor a menor.
    pub fn tags(&self, img: &DynamicImage) -> crate::Result<Vec<(u16, f32)>> {
        // Recorte central cuadrado y 224×224, normalizado como en ImageNet.
        let (w, h) = (img.width(), img.height());
        let side = w.min(h).max(1);
        let sq = img.crop_imm((w - side) / 2, (h - side) / 2, side, side);
        let rgb = sq.resize_exact(224, 224, image::imageops::FilterType::Triangle).to_rgb8();
        const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
        const STD: [f32; 3] = [0.229, 0.224, 0.225];
        let input: Tensor = tract_ndarray::Array4::from_shape_fn((1, 3, 224, 224), |(_, c, y, x)| {
            (rgb.get_pixel(x as u32, y as u32)[c] as f32 / 255.0 - MEAN[c]) / STD[c]
        })
        .into();
        let out = self
            .plan
            .run(tvec!(input.into()))
            .map_err(|e| crate::Error::Other(format!("Error al analizar la foto: {e}")))?;
        let logits = out[0].to_array_view::<f32>().map_err(|e| crate::Error::Other(e.to_string()))?;
        let v: Vec<f32> = logits.iter().copied().collect();
        let max = v.iter().cloned().fold(f32::MIN, f32::max);
        let exps: Vec<f32> = v.iter().map(|x| (x - max).exp()).collect();
        let sum: f32 = exps.iter().sum();
        let mut probs: Vec<(u16, f32)> = exps.iter().enumerate().map(|(i, e)| (i as u16, e / sum)).collect();
        probs.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        Ok(probs.into_iter().take(5).filter(|(_, p)| *p >= MIN_SCORE).collect())
    }
}
