//! sorryhyun's manga fine-tune of PaddleOCR-VL 1.8 on koharu-llm's llama.cpp
//! engine, used as its card has it
//! (https://huggingface.co/sorryhyun/paddleocr-vl-1.8-manga-ft/blob/f5dd948d65cc616b2f19ceb039a4b7a0c7bfa049/README.md).

use std::io::Cursor;

use anyhow::Result;
use icu_properties::{CodePointMapData, props::Script};
use image::{DynamicImage, ImageFormat};
use koharu_llm::{
    Size,
    rig::{
        completion::{
            CompletionRequest, Message,
            message::{DocumentSourceKind, Image, ImageMediaType, UserContent},
        },
        driver::DynModel,
        operation::Completion,
    },
};

use super::{Crops, Texts};

const MODEL: &str = "koharu/paddleocr-vl-1.8-manga";

/// One crop at a time: most of a crop's time is the vision encoder's, which
/// llama.cpp runs on one image at a time, so on 1.6, whose architecture this
/// keeps, eight crops decoded together took no less time than one by one. The
/// largest image takes 1,280 tokens, which leaves a long caption room.
const SIZE: Size = Size {
    sequences: 1,
    context: 4096,
    images: true,
};

/// Asks for a crop's main text, where `OCR2:` asks for the smaller text beside
/// it.
const PROMPT: &str = "OCR:";

/// A handle to the loaded model, whose engine runs on a thread of its own.
#[derive(Clone)]
pub(crate) struct PaddleOcrVl(DynModel<Completion>);

impl PaddleOcrVl {
    pub(crate) async fn load() -> Result<Self> {
        Ok(Self(koharu_llm::connect(MODEL, SIZE).await?))
    }

    /// The text of each of a page's `crops`.
    pub(crate) async fn read(&self, crops: Crops) -> Result<Texts> {
        let mut texts = Vec::with_capacity(crops.len());
        for (block, crop) in crops {
            texts.push((block, self.text(crop).await?));
        }
        Ok(texts)
    }

    async fn text(&self, crop: DynamicImage) -> Result<String> {
        let png = tokio::task::spawn_blocking(move || {
            let mut png = Vec::new();
            crop.write_to(&mut Cursor::new(&mut png), ImageFormat::Png)?;
            anyhow::Ok(png)
        })
        .await??;
        let content = vec![
            UserContent::Image(Image {
                data: DocumentSourceKind::Raw(png),
                media_type: Some(ImageMediaType::PNG),
                detail: None,
                native: None,
            }),
            UserContent::text(PROMPT),
        ];
        let request = CompletionRequest::new(Message::User { content });
        Ok(plain(&self.0.call(request).await?.text()))
    }
}

/// What the model `read` as plain text on one line. It writes furigana as
/// `<rt>…</rt>` after its kanji, which goes, and a line for each one printed:
/// Japanese and Chinese lines join with nothing between them, and Korean and
/// English ones with a space.
fn plain(read: &str) -> String {
    let mut pieces = read.split("<rt>");
    let text: String = pieces
        .next()
        .into_iter()
        .chain(pieces.map(|piece| piece.split_once("</rt>").map_or("", |(_, after)| after)))
        .collect();
    let scripts = CodePointMapData::<Script>::new();
    let unspaced = text.chars().any(|c| {
        matches!(
            scripts.get(c),
            Script::Han | Script::Hiragana | Script::Katakana
        )
    });
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    lines.join(match unspaced {
        true => "",
        false => " ",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_strips_furigana_written_as_rt() {
        assert_eq!(plain("漢字<rt>かんじ</rt>です"), "漢字です");
        assert_eq!(
            plain("彼<rt>かれ</rt>は学生<rt>がくせい</rt>です"),
            "彼は学生です"
        );
        assert_eq!(plain("前<rt>まえ</rt>後<rt>あと</rt>"), "前後");
    }

    #[test]
    fn plain_drops_text_after_an_unclosed_rt() {
        assert_eq!(plain("前<rt>よみ"), "前");
    }

    #[test]
    fn plain_joins_japanese_and_chinese_lines_without_a_space() {
        assert_eq!(plain("こんにちは\n世界"), "こんにちは世界");
        assert_eq!(plain("一行目\n二行目"), "一行目二行目");
        assert_eq!(plain("第一行\n第二行"), "第一行第二行");
    }

    #[test]
    fn plain_joins_english_and_korean_lines_with_a_space() {
        assert_eq!(plain("Hello\nworld"), "Hello world");
        assert_eq!(plain("안녕\n하세요"), "안녕 하세요");
        assert_eq!(plain("Hello<rt>かな</rt>\nworld"), "Hello world");
    }

    #[test]
    fn plain_trims_each_line_and_handles_empty_text() {
        assert_eq!(plain("  Hello  \n  world  "), "Hello world");
        assert_eq!(plain(" こんにちは \n 世界 "), "こんにちは世界");
        assert_eq!(plain(""), "");
    }
}
