use image::DynamicImage;
use koharu_ml::{
    baberu_ocr::BaberuOcr, hayai_ocr::HayaiOcr, manga_ocr_ar::MangaOcrAr,
    manga_ocr_cpt::MangaOcrCptFlex,
};
use koharu_runtime::Device;
use serde::{Deserialize, Serialize};
use strum::{Display, VariantArray};

use super::paddle_ocr_vl::PaddleOcrVl;

/// The recognizers, by id in the section and by name.
#[derive(
    Clone, Copy, Debug, Default, Display, Eq, Hash, PartialEq, Serialize, Deserialize, VariantArray,
)]
#[serde(rename_all = "kebab-case")]
#[derive(specta::Type)]
pub enum Recognizer {
    #[strum(to_string = "Manga OCR AR")]
    MangaOcrAr,
    #[strum(to_string = "Manga OCR CPT-flex")]
    MangaOcrCptFlex,
    #[strum(to_string = "Baberu OCR")]
    BaberuOcr,
    #[default]
    #[strum(to_string = "Hayai OCR")]
    HayaiOcr,
    #[strum(to_string = "PaddleOCR-VL")]
    PaddleOcrVl,
}

impl Recognizer {
    /// The language it reads, as a BCP 47 tag: `und` for one that reads
    /// several and doesn't say which.
    pub(super) fn language(self) -> &'static str {
        match self {
            Self::MangaOcrAr | Self::MangaOcrCptFlex | Self::BaberuOcr => "ja",
            Self::HayaiOcr | Self::PaddleOcrVl => "und",
        }
    }
}

/// A recognizer, loaded.
pub(crate) enum Model {
    /// One on libtorch, which reads on the GPU thread.
    Torch(Box<dyn Recognize + Send>),
    /// The one on llama.cpp, which reads on a thread of its own.
    PaddleOcrVl(PaddleOcrVl),
}

pub(crate) trait Recognize {
    /// Each image's text, in order.
    fn inference(&self, images: &[DynamicImage]) -> anyhow::Result<Vec<String>>;
}

impl Recognize for MangaOcrAr {
    fn inference(&self, images: &[DynamicImage]) -> anyhow::Result<Vec<String>> {
        MangaOcrAr::inference(self, images)
    }
}

impl Recognize for MangaOcrCptFlex {
    fn inference(&self, images: &[DynamicImage]) -> anyhow::Result<Vec<String>> {
        MangaOcrCptFlex::inference(self, images)
    }
}

impl Recognize for BaberuOcr {
    fn inference(&self, images: &[DynamicImage]) -> anyhow::Result<Vec<String>> {
        BaberuOcr::inference(self, images)
    }
}

impl Recognize for HayaiOcr {
    fn inference(&self, images: &[DynamicImage]) -> anyhow::Result<Vec<String>> {
        HayaiOcr::inference(self, images)
    }
}

pub(crate) async fn load(model: Recognizer, device: &'static Device) -> anyhow::Result<Model> {
    Ok(match model {
        Recognizer::MangaOcrAr => Model::Torch(Box::new(MangaOcrAr::load(device).await?)),
        Recognizer::MangaOcrCptFlex => Model::Torch(Box::new(MangaOcrCptFlex::load(device).await?)),
        Recognizer::BaberuOcr => Model::Torch(Box::new(BaberuOcr::load(device).await?)),
        Recognizer::HayaiOcr => Model::Torch(Box::new(HayaiOcr::load(device).await?)),
        Recognizer::PaddleOcrVl => Model::PaddleOcrVl(PaddleOcrVl::load().await?),
    })
}

#[cfg(test)]
mod tests {
    use strum::VariantArray as _;

    use super::*;

    #[test]
    fn recognizer_language_is_ja_for_the_japanese_models_and_und_otherwise() {
        assert_eq!(Recognizer::MangaOcrAr.language(), "ja");
        assert_eq!(Recognizer::MangaOcrCptFlex.language(), "ja");
        assert_eq!(Recognizer::BaberuOcr.language(), "ja");
        assert_eq!(Recognizer::HayaiOcr.language(), "und");
        assert_eq!(Recognizer::PaddleOcrVl.language(), "und");
    }

    #[test]
    fn recognizer_serializes_as_kebab_case_ids_and_displays_its_name() {
        let expected = [
            (Recognizer::MangaOcrAr, "manga-ocr-ar", "Manga OCR AR"),
            (
                Recognizer::MangaOcrCptFlex,
                "manga-ocr-cpt-flex",
                "Manga OCR CPT-flex",
            ),
            (Recognizer::BaberuOcr, "baberu-ocr", "Baberu OCR"),
            (Recognizer::HayaiOcr, "hayai-ocr", "Hayai OCR"),
            (Recognizer::PaddleOcrVl, "paddleocr-vl", "PaddleOCR-VL"),
        ];
        assert_eq!(Recognizer::VARIANTS.len(), expected.len());
        for (model, id, name) in expected {
            assert_eq!(
                serde_json::to_string(&model).expect("an id"),
                format!("\"{id}\"")
            );
            let parsed: Recognizer = serde_json::from_value(serde_json::json!(id)).expect("a model");
            assert_eq!(parsed, model);
            assert_eq!(model.to_string(), name);
        }
        assert_eq!(Recognizer::default(), Recognizer::HayaiOcr);
    }
}
