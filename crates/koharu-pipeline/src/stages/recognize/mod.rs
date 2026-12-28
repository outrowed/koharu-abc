//! Recognition: each block's source wording, read from the scan inside its
//! source's frame, with the glyphs of the page's other blocks there blanked
//! in the crop's median colour: a frame can reach over a neighbour's
//! lettering, which would be read as this block's. One call reads every page
//! the task holds, but for PaddleOCR-VL, which reads a block at a time.

pub(crate) mod model;
pub(crate) mod paddle_ocr_vl;

use image::{DynamicImage, GrayImage, Luma, Rgb, RgbImage};
use koharu_scene::{LayerId, Op, Rect};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tracing::{Instrument as _, info_span};

pub use self::model::Recognizer;
use self::{model::Model, paddle_ocr_vl::PaddleOcrVl};
use super::{Failed, Member, Task, action, key, writable};
use crate::{
    PipelineConfig, Stage,
    stage_remote::{self, RemoteEndpointConfig},
};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[derive(specta::Type)]
pub struct RecognizerConfig {
    pub model: Recognizer,
    /// Where recognition runs remotely, when set; the pipeline runs it
    /// here otherwise, and this setting does nothing in a whole-run
    /// remote run, which runs its own stages on its models.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<RemoteEndpointConfig>,
}

/// A page's blocks, each with the scan inside its frame.
type Crops = Vec<(LayerId, DynamicImage)>;

/// A page's blocks, each with its text.
type Texts = Vec<(LayerId, String)>;

/// What the GPU thread makes of the pages' crops.
enum Reading {
    Done(Vec<Texts>),
    /// Still to do, by a model that reads off that thread.
    ToDo(PaddleOcrVl, Vec<Crops>),
}

pub(crate) async fn recognize(task: &Task, config: &PipelineConfig) -> anyhow::Result<()> {
    let members = task.members.clone();
    let read = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
        let mut read = Vec::new();
        for member in members {
            let _span =
                info_span!("read", stage = %Stage::Recognize, page = member.index + 1).entered();
            if let Some(crops) = crops(&member)? {
                read.push((member, crops));
            }
        }
        Ok(read)
    })
    .await??;
    if read.is_empty() {
        return Ok(());
    }
    let (members, crops): (Vec<Member>, Vec<Crops>) = read.into_iter().unzip();
    let model = config.recognizer.model;
    // A remote recognizer reads every page's crops at its endpoint, in
    // one request per page, and the answers come back under the ids
    // they were sent with. No GPU turn: the scheduler admits a stage
    // with no local model straight away, like a hosted translation.
    if let Some(remote) = &config.recognizer.remote {
        for (member, page) in members.iter().zip(&crops) {
            task.started(&[member]);
            let regions: Vec<(String, DynamicImage)> = page
                .iter()
                .enumerate()
                .map(|(index, (_, image))| (index.to_string(), image.clone()))
                .collect();
            let texts = stage_remote::ocr(remote, &model_name(model), &regions)
                .await
                .map_err(Failed)?;
            let texts: Texts = page.iter().map(|(block, _)| *block).zip(texts).collect();
            write(member, model, texts).await?;
        }
        return Ok(());
    }
    let key = key(Stage::Recognize, config).expect("a recognizer is Koharu's");
    let reading = task
        .inference(&members.iter().collect::<Vec<_>>(), move |models| {
            let recognizer = match models.get(&key, |device| model::load(model, device))? {
                Model::Torch(recognizer) => recognizer,
                Model::PaddleOcrVl(ocr) => return Ok(Reading::ToDo(ocr.clone(), crops)),
            };
            let counts: Vec<usize> = crops.iter().map(Vec::len).collect();
            let (blocks, images): (Vec<LayerId>, Vec<DynamicImage>) =
                crops.into_iter().flatten().unzip();
            let _span = info_span!("ocr", crops = images.len()).entered();
            let texts = recognizer.inference(&images)?;
            anyhow::ensure!(
                texts.len() == images.len(),
                "{} texts for {} blocks",
                texts.len(),
                images.len()
            );
            let mut read = blocks.into_iter().zip(texts);
            let texts: Vec<Texts> = counts
                .into_iter()
                .map(|count| read.by_ref().take(count).collect())
                .collect();
            Ok(Reading::Done(texts))
        })
        .await?;
    match reading {
        Reading::Done(texts) => {
            for (member, texts) in members.iter().zip(texts) {
                write(member, model, texts).await?;
            }
        }
        // It takes so long over a page that each is written as it's read, and
        // the other stages go on meanwhile, as they do beside a local
        // translation.
        Reading::ToDo(ocr, crops) => {
            for (member, crops) in members.iter().zip(crops) {
                let span = info_span!("ocr", crops = crops.len());
                let texts = tokio::select! {
                    texts = ocr.read(crops).instrument(span) => texts?,
                    () = member.cancel.cancelled() => continue,
                };
                write(member, model, texts).await?;
            }
        }
    }
    Ok(())
}

/// The recognizer's id as the remote service names its model.
fn model_name(model: Recognizer) -> String {
    match model {
        Recognizer::MangaOcrAr => "manga-ocr-ar",
        Recognizer::MangaOcrCptFlex => "manga-ocr-cpt-flex",
        Recognizer::BaberuOcr => "baberu-ocr",
        Recognizer::HayaiOcr => "hayai-ocr",
        Recognizer::PaddleOcrVl => "paddleocr-vl",
    }
    .to_owned()
}

/// Writes the `texts` `model` read on `member`'s page to their blocks.
async fn write(member: &Member, model: Recognizer, texts: Texts) -> anyhow::Result<()> {
    member
        .apply(Stage::Recognize, move |session| {
            let project = session.project();
            let name = model.to_string();
            let mut ops = Vec::new();
            for (block, text) in texts {
                if writable(&project, block).is_none() {
                    continue;
                }
                ops.push(Op::UpdateLayer {
                    layer: block.into(),
                    patch: json!({"source": {"content": text, "language": model.language()}}),
                });
                ops.push(Op::SetAttribute {
                    layer: block.into(),
                    namespace: "c2pa".to_owned(),
                    key: "ocr".to_owned(),
                    value: Some(action("c2pa.created", &name, None)),
                });
            }
            Ok(ops)
        })
        .await
}

/// Each of the page's blocks the task works on, and the scan inside its
/// source's frame; `None` when there's none.
fn crops(member: &Member) -> anyhow::Result<Option<Crops>> {
    let Some((project, scan)) = member.scan()? else {
        return Ok(None);
    };
    let (width, height) = (scan.width(), scan.height());
    let masks: Vec<(LayerId, Rect, GrayImage)> = {
        let session = member.session.lock();
        project
            .blocks(member.page)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(id, block)| {
                let tiles = session.tiles(block.mask.id, None).ok()?;
                let (rect, mask) = tiles.coverage(width, height)?;
                Some((id, rect, mask))
            })
            .collect()
    };
    let crops: Crops = member
        .blocks(&project)
        .into_iter()
        .filter_map(|(id, block)| {
            let rect = Rect::covering(block.source.bounds()?, width, height)?;
            let mut crop = scan
                .crop_imm(rect.x as u32, rect.y as u32, rect.width, rect.height)
                .to_rgb8();
            blank(&mut crop, rect, id, &masks);
            Some((id, DynamicImage::ImageRgb8(crop)))
        })
        .collect();
    Ok((!crops.is_empty()).then_some(crops))
}

/// Blanks in `crop`, the scan over `rect`, the pixels of the other blocks'
/// `masks` that block `own`'s mask doesn't hold, in the crop's median colour.
fn blank(crop: &mut RgbImage, rect: Rect, own: LayerId, masks: &[(LayerId, Rect, GrayImage)]) {
    // Each channel's middle value, the one a sort would put at `len / 2`:
    // count the pixels of each value, then add the counts up from 0 until they
    // pass the middle. An empty crop has none, and gets white.
    let middle = crop.pixels().len() / 2;
    let median: [u8; 3] = std::array::from_fn(|channel| {
        let mut counts = [0; 256];
        for pixel in crop.pixels() {
            counts[usize::from(pixel[channel])] += 1;
        }
        let mut seen = 0;
        for (value, count) in counts.into_iter().enumerate() {
            seen += count;
            if seen > middle {
                return value as u8;
            }
        }
        u8::MAX
    });
    // The crop's pixels the other blocks' masks hold, and those `own`'s do.
    // Each mask is read only where it lies over the crop.
    let (width, height) = crop.dimensions();
    let mut others = GrayImage::new(width, height);
    let mut mine = GrayImage::new(width, height);
    for (id, at, mask) in masks {
        let held = if *id == own { &mut mine } else { &mut others };
        let (left, top) = (at.x - rect.x, at.y - rect.y);
        let columns = left.max(0)..(left + mask.width() as i32).min(width as i32);
        let rows = top.max(0)..(top + mask.height() as i32).min(height as i32);
        for y in rows {
            for x in columns.clone() {
                if mask.get_pixel((x - left) as u32, (y - top) as u32)[0] != 0 {
                    held.put_pixel(x as u32, y as u32, Luma([u8::MAX]));
                }
            }
        }
    }
    for (x, y, pixel) in crop.enumerate_pixels_mut() {
        if others.get_pixel(x, y)[0] != 0 && mine.get_pixel(x, y)[0] == 0 {
            *pixel = Rgb(median);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{io::Cursor, sync::Arc};

    use image::{ImageFormat, Rgb};
    use koharu_scene::{Content, Created, Edit, Hash, Meta, PageId, Session};
    use parking_lot::Mutex;
    use petgraph::stable_graph::NodeIndex;
    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::RunId;

    fn member(session: Arc<Mutex<Session>>, page: PageId) -> Member {
        Member {
            run: RunId(0),
            job: NodeIndex::new(0),
            page,
            index: 0,
            blocks: None,
            session,
            cancel: CancellationToken::new(),
            started: Default::default(),
        }
    }

    fn layer_ids(change: &koharu_scene::Change) -> Vec<LayerId> {
        change
            .created
            .iter()
            .filter_map(|created| match created {
                Created::Layer { id, label: Some(label) }
                    if !label.contains('.') =>
                {
                    Some(*id)
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn model_name_is_the_remote_services_id_for_each_recognizer() {
        assert_eq!(model_name(Recognizer::MangaOcrAr), "manga-ocr-ar");
        assert_eq!(model_name(Recognizer::MangaOcrCptFlex), "manga-ocr-cpt-flex");
        assert_eq!(model_name(Recognizer::BaberuOcr), "baberu-ocr");
        assert_eq!(model_name(Recognizer::HayaiOcr), "hayai-ocr");
        assert_eq!(model_name(Recognizer::PaddleOcrVl), "paddleocr-vl");
    }

    #[test]
    fn blank_replaces_only_the_other_blocks_mask_with_the_median() {
        let colors = [
            [10u8, 11, 12],
            [30, 31, 32],
            [90, 91, 92],
            [70, 71, 72],
        ];
        let mut crop = RgbImage::from_fn(4, 1, |x, _| Rgb(colors[x as usize]));
        let rect = Rect {
            x: 10,
            y: 20,
            width: 4,
            height: 1,
        };
        let own = LayerId(uuid::Uuid::from_u128(1));
        let other = LayerId(uuid::Uuid::from_u128(2));
        let mask = |pixels: &[(u32, u8)]| {
            let mut mask = GrayImage::new(4, 1);
            for &(x, value) in pixels {
                mask.put_pixel(x, 0, Luma([value]));
            }
            mask
        };
        let masks = vec![
            (own, rect, mask(&[(0, 255), (1, 255)])),
            (other, rect, mask(&[(1, 255), (2, 255)])),
        ];
        blank(&mut crop, rect, own, &masks);
        // The median of [10, 30, 90, 70] is the value at index 2: 70.
        assert_eq!(crop.get_pixel(0, 0), &Rgb(colors[0]));
        assert_eq!(crop.get_pixel(1, 0), &Rgb(colors[1]));
        assert_eq!(crop.get_pixel(2, 0), &Rgb([70, 71, 72]));
        assert_eq!(crop.get_pixel(3, 0), &Rgb(colors[3]));
    }

    #[test]
    fn blank_clips_a_neighbours_mask_that_starts_outside_the_crop() {
        let mut crop = RgbImage::from_fn(2, 2, |x, y| {
            let value = [10u8, 20, 30, 40][(y * 2 + x) as usize];
            Rgb([value, value, value])
        });
        let rect = Rect {
            x: 5,
            y: 6,
            width: 2,
            height: 2,
        };
        let own = LayerId(uuid::Uuid::from_u128(1));
        let other = LayerId(uuid::Uuid::from_u128(2));
        let mask = GrayImage::from_pixel(2, 2, Luma([255]));
        let at = Rect {
            x: 4,
            y: 5,
            width: 2,
            height: 2,
        };
        blank(&mut crop, rect, own, &[(other, at, mask)]);
        // Only the mask's lower-right pixel lies over the crop, at its top
        // left; the median of [10, 20, 30, 40] is 30.
        assert_eq!(crop.get_pixel(0, 0), &Rgb([30, 30, 30]));
        assert_eq!(crop.get_pixel(1, 0), &Rgb([20, 20, 20]));
        assert_eq!(crop.get_pixel(0, 1), &Rgb([30, 30, 30]));
        assert_eq!(crop.get_pixel(1, 1), &Rgb([40, 40, 40]));
    }

    #[test]
    fn blank_handles_an_empty_crop() {
        let mut crop = RgbImage::new(0, 0);
        let rect = Rect {
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        };
        let own = LayerId(uuid::Uuid::from_u128(1));
        blank(&mut crop, rect, own, &[(own, rect, GrayImage::new(0, 0))]);
        assert_eq!(crop.dimensions(), (0, 0));
    }

    #[test]
    fn crops_without_a_scan_returns_none() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let mut session =
            Session::create(dir.path().join("test.khr"), Meta::default())?;
        session.apply(Edit {
            label: "test".to_owned(),
            ops: serde_json::from_value(serde_json::json!([
                {"op": "add_page", "id": "$p", "index": 0, "size": {"width": 32, "height": 32}},
                {"op": "add_layer", "id": "$b", "page": "$p", "index": 0, "layer": {
                    "kind": "block",
                    "source": {"frame": {"box": {"bounds": {"x": 0.0, "y": 0.0, "width": 8.0, "height": 8.0}}}},
                }},
            ]))?,
        })?;
        let page = session.project().pages().next().expect("a page").id;
        let member = self::member(Arc::new(Mutex::new(session)), page);
        assert!(crops(&member)?.is_none());
        Ok(())
    }

    #[test]
    fn crops_reads_each_blocks_frame_and_blanks_a_neighbours_mask() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let mut png = Vec::new();
        RgbImage::from_fn(32, 32, |x, y| Rgb([x as u8, y as u8, 0]))
            .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)?;
        let hash = Hash::of(&png);
        let mut session =
            Session::create(dir.path().join("test.khr"), Meta::default())?;
        let change = session.apply(Edit {
            label: "test".to_owned(),
            ops: serde_json::from_value(serde_json::json!([
                {"op": "add_file", "bytes": png},
                {"op": "add_page", "id": "$p", "index": 0, "background": hash},
                {"op": "add_layer", "id": "$a", "page": "$p", "index": 0, "layer": {
                    "kind": "block",
                    "source": {"frame": {"box": {"bounds": {"x": 0.0, "y": 0.0, "width": 8.0, "height": 8.0}}}},
                }},
                {"op": "write_pixels", "layer": "$a.mask",
                    "rect": {"x": 0, "y": 0, "width": 4, "height": 4},
                    "pixels": vec![255u8; 16]},
                {"op": "add_layer", "id": "$b", "page": "$p", "index": 1, "layer": {
                    "kind": "block",
                    "source": {"frame": {"box": {"bounds": {"x": 4.0, "y": 4.0, "width": 8.0, "height": 8.0}}}},
                }},
                {"op": "write_pixels", "layer": "$b.mask",
                    "rect": {"x": 5, "y": 5, "width": 2, "height": 2},
                    "pixels": vec![255u8; 4]},
            ]))?,
        })?;
        let ids = layer_ids(&change);
        assert_eq!(ids.len(), 2);
        let page = session.project().pages().next().expect("a page").id;
        let member = self::member(Arc::new(Mutex::new(session)), page);
        let crops = crops(&member)?.expect("two crops");
        assert_eq!(crops.len(), 2);
        let a = crops
            .iter()
            .find(|(id, _)| *id == ids[0])
            .expect("the first block");
        let a = a.1.to_rgb8();
        assert_eq!(a.dimensions(), (8, 8));
        assert_eq!(a.get_pixel(0, 0), &Rgb([0, 0, 0]));
        // The other block's mask covers page pixel (5, 5); the crop's median
        // is x=4, y=4, black.
        assert_eq!(a.get_pixel(5, 5), &Rgb([4, 4, 0]));
        let b = crops
            .iter()
            .find(|(id, _)| *id == ids[1])
            .expect("the second block");
        let b = b.1.to_rgb8();
        assert_eq!(b.dimensions(), (8, 8));
        // Its own mask keeps its pixel.
        assert_eq!(b.get_pixel(1, 1), &Rgb([5, 5, 0]));
        Ok(())
    }

    #[tokio::test]
    async fn write_sets_a_writable_blocks_source_and_ocr_provenance() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let mut session =
            Session::create(dir.path().join("test.khr"), Meta::default())?;
        let change = session.apply(Edit {
            label: "test".to_owned(),
            ops: serde_json::from_value(serde_json::json!([
                {"op": "add_page", "id": "$p", "index": 0, "size": {"width": 100, "height": 100}},
                {"op": "add_layer", "id": "$open", "page": "$p", "index": 0, "layer": {"kind": "block", "source": {}}},
                {"op": "add_layer", "id": "$locked", "page": "$p", "index": 1, "layer": {"kind": "block", "source": {}}},
                {"op": "update_layer", "layer": "$locked", "patch": {"locked": true}},
            ]))?,
        })?;
        let ids = layer_ids(&change);
        assert_eq!(ids.len(), 2);
        let page = session.project().pages().next().expect("a page").id;
        let session = Arc::new(Mutex::new(session));
        let member = self::member(session.clone(), page);
        write(
            &member,
            Recognizer::MangaOcrAr,
            vec![
                (ids[0], "にゃー".to_owned()),
                (ids[1], "にゃん".to_owned()),
            ],
        )
        .await?;
        let session = session.lock();
        let project = session.project();
        let open = project.layer(ids[0])?;
        let Content::Block(block) = &open.content else {
            panic!("a block");
        };
        assert_eq!(block.source.content.text(), "にゃー");
        assert_eq!(block.source.language.to_string(), "ja");
        let ocr = open
            .attributes
            .get("c2pa")
            .and_then(|attributes| attributes.get("ocr"))
            .expect("OCR provenance");
        assert_eq!(ocr["action"], "c2pa.created");
        assert_eq!(ocr["softwareAgent"]["name"], "Manga OCR AR");
        let locked = project.layer(ids[1])?;
        let Content::Block(block) = &locked.content else {
            panic!("a block");
        };
        assert_eq!(block.source.content.text(), "");
        assert!(locked.attributes.is_empty());
        Ok(())
    }
}
