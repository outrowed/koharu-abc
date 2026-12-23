//! The per-stage inference routes over a real socket: the token, the
//! catalog, and the refusals a later stage makes of a request — none of
//! which loads a model. A call that would run one is covered by the
//! weight-free unit tests in `inference.rs` and the `#[ignore]`d
//! live-model test below.

use std::io::Cursor;

use image::{DynamicImage, GrayImage, ImageFormat, Luma, RgbaImage};
use koharu_pipeline::{Pipeline, PipelineConfig};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::TcpStream,
};

/// A server on a free port of this machine, and its address.
async fn serve(token: Option<&str>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port");
    let address = listener.local_addr().expect("an address");
    let router = koharu_server::router(
        Pipeline::new(PipelineConfig::default()),
        token.map(str::to_owned),
    );
    tokio::spawn(async move { axum::serve(listener, router).await });
    format!("http://{address}")
}

fn png(image: &DynamicImage) -> Vec<u8> {
    let mut bytes = Vec::new();
    image
        .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
        .expect("a png");
    bytes
}

/// One HTTP/1.1 request over a raw socket, its status and body back.
/// The body is the (possibly chunked) tail after the headers; tests
/// read only what an error or the catalog names, never binary.
async fn ask(address: &str, request: &[u8]) -> (u16, String) {
    let host = address.strip_prefix("http://").expect("an address");
    let mut stream = TcpStream::connect(host).await.expect("connect");
    stream
        .write_all(request)
        .await
        .expect("send");
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await.expect("read");
    let text = String::from_utf8_lossy(&answer).into_owned();
    let status: u16 = text
        .split_whitespace()
        .nth(1)
        .and_then(|status| status.parse().ok())
        .expect("a status");
    let body = text
        .split("\r\n\r\n")
        .nth(1)
        .unwrap_or_default()
        .to_owned();
    (status, body)
}

fn multipart(parts: &[(&str, &[u8])]) -> Vec<u8> {
    let boundary = "----koharu-test-boundary";
    let mut body = Vec::new();
    for (name, value) in parts {
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        body.extend_from_slice(
            format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes(),
        );
        body.extend_from_slice(value);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    body
}

fn post(path: &str, token: Option<&str>, body: &[u8]) -> Vec<u8> {
    // The body carries binary PNGs, so the request stays bytes end to
    // end; a lossy string round trip would corrupt the payload while
    // Content-Length still counts the original.
    let mut request = format!(
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: multipart/form-data; boundary=----koharu-test-boundary\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    )
    .into_bytes();
    if let Some(token) = token {
        request.extend_from_slice(format!("Authorization: Bearer {token}\r\n").as_bytes());
    }
    request.extend_from_slice(b"\r\n");
    request.extend_from_slice(body);
    request
}

#[tokio::test]
async fn a_server_with_a_token_refuses_inference_without_it() {
    let url = serve(Some("secret")).await;
    let (status, _) = ask(
        &url,
        &post("/v1/ocr", None, &multipart(&[("ids", b"[\"a\"]")])),
    )
    .await;
    assert_eq!(status, 401);
    let (status, _) = ask(
        &url,
        &post("/v1/ocr", Some("wrong"), &multipart(&[("ids", b"[\"a\"]")])),
    )
    .await;
    assert_eq!(status, 401);
    // With the token, the call goes on to its own refusal: no crops.
    let (status, body) = ask(
        &url,
        &post("/v1/ocr", Some("secret"), &multipart(&[("ids", b"[]")])),
    )
    .await;
    assert_eq!(status, 400, "{body}");
    assert!(body.contains("OCR images are required"), "{body}");
}

#[tokio::test]
async fn the_catalog_lists_every_stage_model() {
    let url = serve(None).await;
    let (status, body) = ask(
        &url,
        b"GET /v1/models HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(status, 200, "{body}");
    for id in ["Koharu Layout HighRes", "Hayai OCR", "LaMa", "FLUX.3 Klein"] {
        assert!(body.contains(id), "{body}");
    }
}

#[tokio::test]
async fn ocr_with_mismatched_ids_is_refused_before_any_model_loads() {
    let url = serve(None).await;
    let crop = png(&DynamicImage::ImageLuma8(GrayImage::new(4, 4)));
    let body = multipart(&[("ids", b"[\"a\",\"b\"]"), ("images", &crop)]);
    let (status, text) = ask(&url, &post("/v1/ocr", None, &body)).await;
    assert_eq!(status, 400, "{text}");
    assert!(text.contains("does not match"), "{text}");
}

#[tokio::test]
async fn edits_refuses_a_mask_of_the_wrong_size_and_a_url_format() {
    let url = serve(None).await;
    let image = png(&DynamicImage::ImageLuma8(GrayImage::new(4, 4)));
    let mut rgba = RgbaImage::new(3, 3);
    rgba.put_pixel(0, 0, image::Rgba([255, 255, 255, 0]));
    let mask = png(&DynamicImage::ImageRgba8(rgba));
    let body = multipart(&[("image", &image), ("mask", &mask)]);
    let (status, text) = ask(&url, &post("/v1/images/edits", None, &body)).await;
    assert_eq!(status, 400, "{text}");
    assert!(text.contains("do not match"), "{text}");

    let mut gray = GrayImage::new(4, 4);
    gray.put_pixel(0, 0, Luma([255]));
    let mask = png(&DynamicImage::ImageLuma8(gray));
    let body = multipart(&[
        ("image", &image),
        ("mask", &mask),
        ("response_format", b"url"),
    ]);
    let (status, text) = ask(&url, &post("/v1/images/edits", None, &body)).await;
    assert_eq!(status, 400, "{text}");
    assert!(text.contains("url"), "{text}");
}

#[tokio::test]
async fn detect_refuses_an_unknown_model_before_loading() {
    let url = serve(None).await;
    let image = png(&DynamicImage::ImageLuma8(GrayImage::new(4, 4)));
    let body = multipart(&[("image", &image), ("model", b"nope")]);
    let (status, text) = ask(&url, &post("/v1/detect", None, &body)).await;
    assert_eq!(status, 400, "{text}");
    assert!(text.contains("unsupported detector model"), "{text}");
}

/// A live detection and OCR through this server, on checkpoints a
/// network can fetch. Downloads them; run explicitly, as the ml crate's
/// checkpoint tests are.
#[tokio::test]
#[ignore = "downloads checkpoints and requires a GPU"]
async fn live_detect_and_ocr_answer_on_the_wire() {
    let url = serve(None).await;
    let mut gray = GrayImage::new(32, 32);
    gray.put_pixel(1, 1, Luma([255]));
    let image = png(&DynamicImage::ImageLuma8(gray));
    let body = multipart(&[("image", &image)]);
    let (status, text) = ask(&url, &post("/v1/detect", None, &body)).await;
    assert_eq!(status, 200, "{text}");
    assert!(text.contains("\"detections\""), "{text}");

    let body = multipart(&[("ids", b"[\"a\"]"), ("images", &image)]);
    let (status, text) = ask(&url, &post("/v1/ocr", None, &body)).await;
    assert_eq!(status, 200, "{text}");
    assert!(text.contains("\"results\""), "{text}");
}
