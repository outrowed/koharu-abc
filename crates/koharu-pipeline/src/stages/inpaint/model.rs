//! The inpainters, and how each redraws a window: LaMa under the mask, the
//! edit models all of it. Each returns what it drew; the redraw fits it back
//! to the window the same way for all of them.

use anyhow::Context as _;
use image::{DynamicImage, GrayImage, RgbImage};
use koharu_ml::{
    Canceller,
    flux3_klein::{self, Flux3Klein},
    ideogram4_6::{self, Ideogram46},
    lama::{self, Lama},
    manga_inpainting::{self, MangaInpainting},
    mi_gan::MiGan,
    powerpaint::PowerPaint,
    qwen_image::{self, QwenImage},
    qwen_image_uncensored::{self, QwenImageUncensored},
};
use koharu_runtime::Device;
use serde::{Deserialize, Serialize};
use strum::{Display, VariantArray};

use crate::stage_remote::{self, RemoteEndpointConfig};

/// The inpainters, by id in the section and by name.
#[derive(
    Clone, Copy, Debug, Default, Display, Eq, Hash, PartialEq, Serialize, Deserialize, VariantArray,
)]
#[serde(rename_all = "kebab-case")]
#[derive(specta::Type)]
pub enum Inpainter {
    #[default]
    #[strum(to_string = "LaMa")]
    Lama,
    #[strum(to_string = "Manga Inpainting")]
    MangaInpainting,
    #[strum(to_string = "MI-GAN")]
    MiGan,
    #[strum(to_string = "PowerPaint")]
    #[serde(rename = "powerpaint")]
    PowerPaint,
    #[strum(to_string = "FLUX.3 Klein")]
    Flux3Klein,
    #[strum(to_string = "Qwen-Image 2.1 Turbo")]
    QwenImage,
    #[strum(to_string = "Qwen-Image 2.1 Uncensored")]
    QwenImageUncensored,
    #[serde(rename = "ideogram-4.6")]
    #[strum(to_string = "Ideogram 4.6 dev")]
    Ideogram46,
}

/// An inpainter, loaded.
pub(crate) type Model = Box<dyn Inpaint + Send>;

pub(crate) trait Inpaint {
    /// `image` redrawn where `mask` is set, after `prompt`, which may be
    /// blank, as the model drew it: an edit model on its own grid, and all of
    /// it.
    fn inference(
        &self,
        image: &RgbImage,
        mask: &GrayImage,
        prompt: &str,
    ) -> anyhow::Result<RgbImage>;

    /// Whether it's a generative edit model, which redraws the whole image
    /// rather than only the mask, so all of what it drew is worth keeping.
    fn generative(&self) -> bool {
        false
    }

    /// The longest side of a window it redraws in one pass.
    fn pass(&self) -> u32 {
        u32::MAX
    }

    /// What stops a redraw under way, for a model that can be stopped.
    fn canceller(&self) -> Option<Canceller> {
        None
    }
}

impl Inpaint for Lama {
    fn inference(
        &self,
        image: &RgbImage,
        mask: &GrayImage,
        // It takes no prompt.
        _: &str,
    ) -> anyhow::Result<RgbImage> {
        Lama::inference(self, &DynamicImage::ImageRgb8(image.clone()), mask)
    }

    /// Past it LaMa crops around each masked region and runs once for each.
    fn pass(&self) -> u32 {
        lama::WHOLE
    }
}

impl Inpaint for MangaInpainting {
    fn inference(
        &self,
        image: &RgbImage,
        mask: &GrayImage,
        // It takes no prompt.
        _: &str,
    ) -> anyhow::Result<RgbImage> {
        MangaInpainting::inference(self, image, mask)
    }

    /// Past it the model crops around each masked region and runs once for
    /// each.
    fn pass(&self) -> u32 {
        manga_inpainting::WHOLE
    }
}

impl Inpaint for MiGan {
    fn inference(
        &self,
        image: &RgbImage,
        mask: &GrayImage,
        // It takes no prompt.
        _: &str,
    ) -> anyhow::Result<RgbImage> {
        MiGan::inference(self, image, mask)
    }
}

impl Inpaint for PowerPaint {
    fn canceller(&self) -> Option<Canceller> {
        Some(PowerPaint::canceller(self))
    }

    fn inference(
        &self,
        image: &RgbImage,
        mask: &GrayImage,
        prompt: &str,
    ) -> anyhow::Result<RgbImage> {
        PowerPaint::inference(self, image, mask, prompt)
    }
}

impl Inpaint for Flux3Klein {
    /// An edit of the window, its only reference, as Black Forest Labs and
    /// stable-diffusion.cpp publish the model's editing; neither inpaints it.
    /// It edits the window at its own size, at most a megapixel rather than
    /// upstream's 4, as the other edit models do: 1.7 took a 6 GB GPU holding
    /// the other models two to three minutes a step (koharu-rs/koharu#2046).
    fn inference(
        &self,
        image: &RgbImage,
        // An edit finds the lettering itself.
        _: &GrayImage,
        prompt: &str,
    ) -> anyhow::Result<RgbImage> {
        Flux3Klein::generate(
            self,
            &[DynamicImage::ImageRgb8(image.clone())],
            prompt,
            &flux3_klein::GenerateOptions {
                max_reference_pixels: 1024 * 1024,
                ..flux3_klein::GenerateOptions::default()
            },
        )?
        .into_iter()
        .next()
        .context("FLUX.3 Image Klein returned no image")
    }

    fn generative(&self) -> bool {
        true
    }

    fn canceller(&self) -> Option<Canceller> {
        Some(Flux3Klein::canceller(self))
    }
}

impl Inpaint for QwenImage {
    /// An edit of the window, its one condition image, on Turbo's 8 sigmas,
    /// as Qwen publishes the model's editing; it has no inpainting pipeline.
    /// It edits the window at its own size, at most a megapixel, as FLUX.3
    /// does and as ComfyUI's Qwen-Image 2.1 edit template keeps a reference.
    fn inference(
        &self,
        image: &RgbImage,
        // An edit finds the lettering itself.
        _: &GrayImage,
        prompt: &str,
    ) -> anyhow::Result<RgbImage> {
        let side = (f64::from(image.width()) * f64::from(image.height())).sqrt();
        let options = qwen_image::Options {
            output_resolution: side.min(1024.0).round() as u32,
            ..qwen_image::Options::default()
        };
        let edited = QwenImage::generate(
            self,
            prompt,
            &[DynamicImage::ImageRgb8(image.clone())],
            &options,
        )?
        .into_iter()
        .next()
        .context("Qwen-Image 2.1 Turbo returned no image")?;
        Ok(DynamicImage::ImageRgba8(edited).into_rgb8())
    }

    fn generative(&self) -> bool {
        true
    }

    fn canceller(&self) -> Option<Canceller> {
        Some(QwenImage::canceller(self))
    }
}

impl Inpaint for QwenImageUncensored {
    /// An edit of the window, its one condition image, in the Turbo LoRA's 8
    /// steps, as Qwen-Image 2.1 Turbo edits it.
    fn inference(
        &self,
        image: &RgbImage,
        // An edit finds the lettering itself.
        _: &GrayImage,
        prompt: &str,
    ) -> anyhow::Result<RgbImage> {
        let side = (f64::from(image.width()) * f64::from(image.height())).sqrt();
        let options = qwen_image_uncensored::Options {
            output_resolution: side.min(1024.0).round() as u32,
            ..qwen_image_uncensored::Options::default()
        };
        let edited = QwenImageUncensored::generate(
            self,
            prompt,
            &[DynamicImage::ImageRgb8(image.clone())],
            &options,
        )?
        .into_iter()
        .next()
        .context("Qwen-Image 2.1 Uncensored returned no image")?;
        Ok(DynamicImage::ImageRgba8(edited).into_rgb8())
    }

    fn generative(&self) -> bool {
        true
    }

    fn canceller(&self) -> Option<Canceller> {
        Some(QwenImageUncensored::canceller(self))
    }
}

impl Inpaint for Ideogram46 {
    /// An edit of the window, its one reference, as Ideogram publishes the
    /// model's editing; it has no inpainting pipeline. It edits the window at
    /// its own size, at most a megapixel as Qwen-Image 2.1 Turbo does rather
    /// than upstream's 16: a window's tokens grow with its area, and their
    /// attention with its square. The edit comes back at the window's size,
    /// as upstream returns one at its reference's.
    fn inference(
        &self,
        image: &RgbImage,
        // An edit finds the lettering itself.
        _: &GrayImage,
        prompt: &str,
    ) -> anyhow::Result<RgbImage> {
        Ideogram46::generate(
            self,
            prompt,
            &[DynamicImage::ImageRgb8(image.clone())],
            &ideogram4_6::Options {
                max_reference_pixels: 1024 * 1024,
                ..ideogram4_6::Options::default()
            },
        )
    }

    fn generative(&self) -> bool {
        true
    }

    fn canceller(&self) -> Option<Canceller> {
        Some(Ideogram46::canceller(self))
    }
}

impl Inpainter {
    /// Whether it redraws by editing the window it is shown, prompt and
    /// all, rather than by filling only the mask: the generative models.
    pub(super) fn is_generative(self) -> bool {
        matches!(
            self,
            Self::Flux3Klein
                | Self::QwenImage
                | Self::QwenImageUncensored
                | Self::Ideogram46
        )
    }

    /// Whether the model takes a prompt: every model but the mask-filling
    /// ones that take none.
    pub(super) fn takes_prompt(self) -> bool {
        !matches!(self, Self::Lama | Self::MangaInpainting | Self::MiGan)
    }

    /// The id the remote service names this model by.
    pub(super) fn remote_name(self) -> &'static str {
        match self {
            Self::Lama => "lama",
            Self::MangaInpainting => "manga-inpainting",
            Self::MiGan => "mi-gan",
            Self::PowerPaint => "powerpaint",
            Self::Flux3Klein => "flux3-klein",
            Self::QwenImage => "qwen-image",
            Self::QwenImageUncensored => "qwen-image-uncensored",
            Self::Ideogram46 => "ideogram-4.6",
        }
    }
}

impl Inpaint for Painted {
    fn inference(
        &self,
        image: &RgbImage,
        mask: &GrayImage,
        prompt: &str,
    ) -> anyhow::Result<RgbImage> {
        tokio::runtime::Handle::current()
            .block_on(stage_remote::inpaint(
                &self.endpoint,
                self.model.remote_name(),
                self.prompt(prompt),
                &DynamicImage::ImageRgb8(image.clone()),
                mask,
            ))
            .map(|drawn| drawn.to_rgb8())
    }

    fn generative(&self) -> bool {
        self.model.is_generative()
    }

    fn pass(&self) -> u32 {
        u32::MAX
    }

    /// What stops a redraw under way: an HTTP call stops with its
    /// window, so there is none.
    fn canceller(&self) -> Option<Canceller> {
        None
    }
}

/// An inpainter at a remote endpoint, redrawing window by window.
pub(super) struct Painted {
    endpoint: RemoteEndpointConfig,
    model: Inpainter,
}

impl Painted {
    pub(super) fn new(endpoint: RemoteEndpointConfig, model: Inpainter) -> Self {
        Self { endpoint, model }
    }

    /// What `prompt` is sent as: nothing for a model that takes none,
    /// so no `prompt` field crosses at all.
    fn prompt<'a>(&self, prompt: &'a str) -> Option<&'a str> {
        match self.model.takes_prompt() {
            true => Some(prompt),
            false => None,
        }
    }
}

pub(crate) async fn load(model: Inpainter, device: &'static Device) -> anyhow::Result<Model> {
    Ok(match model {
        Inpainter::Lama => Box::new(Lama::load(device).await?),
        Inpainter::MangaInpainting => Box::new(MangaInpainting::load(device).await?),
        Inpainter::MiGan => Box::new(MiGan::load(device).await?),
        Inpainter::PowerPaint => Box::new(PowerPaint::load(device).await?),
        Inpainter::Flux3Klein => Box::new(Flux3Klein::load(device).await?),
        Inpainter::QwenImage => Box::new(QwenImage::load(device).await?),
        Inpainter::QwenImageUncensored => Box::new(QwenImageUncensored::load(device).await?),
        Inpainter::Ideogram46 => Box::new(Ideogram46::load(device).await?),
    })
}

#[cfg(test)]
mod tests {
    use strum::VariantArray as _;

    use super::*;

    const REMOTE_NAMES: [(Inpainter, &str); 8] = [
        (Inpainter::Lama, "lama"),
        (Inpainter::MangaInpainting, "manga-inpainting"),
        (Inpainter::MiGan, "mi-gan"),
        (Inpainter::PowerPaint, "powerpaint"),
        (Inpainter::Flux3Klein, "flux3-klein"),
        (Inpainter::QwenImage, "qwen-image"),
        (Inpainter::QwenImageUncensored, "qwen-image-uncensored"),
        (Inpainter::Ideogram46, "ideogram-4.6"),
    ];

    #[test]
    fn remote_name_maps_every_inpainter() {
        assert_eq!(REMOTE_NAMES.len(), Inpainter::VARIANTS.len());
        for (model, expected) in REMOTE_NAMES {
            assert_eq!(model.remote_name(), expected, "{model}");
        }
        for model in Inpainter::VARIANTS {
            assert!(
                REMOTE_NAMES.iter().any(|(known, _)| *known == *model),
                "{model}"
            );
        }
    }

    #[test]
    fn is_generative_maps_the_edit_models_only() {
        for (model, expected) in [
            (Inpainter::Lama, false),
            (Inpainter::MangaInpainting, false),
            (Inpainter::MiGan, false),
            (Inpainter::PowerPaint, false),
            (Inpainter::Flux3Klein, true),
            (Inpainter::QwenImage, true),
            (Inpainter::QwenImageUncensored, true),
            (Inpainter::Ideogram46, true),
        ] {
            assert_eq!(model.is_generative(), expected, "{model}");
        }
    }

    #[test]
    fn takes_prompt_covers_the_promptless_models() {
        for (model, expected) in [
            (Inpainter::Lama, false),
            (Inpainter::MangaInpainting, false),
            (Inpainter::MiGan, false),
            (Inpainter::PowerPaint, true),
            (Inpainter::Flux3Klein, true),
            (Inpainter::QwenImage, true),
            (Inpainter::QwenImageUncensored, true),
            (Inpainter::Ideogram46, true),
        ] {
            assert_eq!(model.takes_prompt(), expected, "{model}");
        }
    }

    #[test]
    fn painted_prompts_only_models_that_take_one() {
        for model in Inpainter::VARIANTS {
            let model = *model;
            let painted = Painted::new(RemoteEndpointConfig::default(), model);
            let prompt = "remove the lettering";
            assert_eq!(
                painted.prompt(prompt),
                model.takes_prompt().then_some(prompt),
                "{model}"
            );
            assert_eq!(
                painted.prompt(""),
                model.takes_prompt().then_some(""),
                "{model}"
            );
        }
    }

    #[test]
    fn painted_reports_generative_pass_and_canceller() {
        for model in Inpainter::VARIANTS {
            let model = *model;
            let painted = Painted::new(RemoteEndpointConfig::default(), model);
            assert_eq!(
                <Painted as Inpaint>::generative(&painted),
                model.is_generative(),
                "{model}"
            );
            assert_eq!(<Painted as Inpaint>::pass(&painted), u32::MAX, "{model}");
            assert!(
                <Painted as Inpaint>::canceller(&painted).is_none(),
                "{model}"
            );
        }
    }
}
