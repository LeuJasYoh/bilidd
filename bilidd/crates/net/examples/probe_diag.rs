//! 探测诊断：对照不同 Accept-Encoding 下的 CDN 响应（隔离 driver）。
//! 用法：cargo run -p net --example probe_diag -- <url>

use reqwest::header::{HeaderValue, ACCEPT_ENCODING, RANGE};
use reqwest::Method;

use net::{ClientOptions, HttpClient};

async fn get_range(client: &reqwest::Client, url: &str, ae: Option<&str>) {
    let mut req = client
        .request(Method::GET, url)
        .header(RANGE, HeaderValue::from_static("bytes=0-0"));
    if let Some(ae) = ae {
        req = req.header(ACCEPT_ENCODING, HeaderValue::from_str(ae).unwrap());
    }
    match req.send().await {
        Ok(resp) => println!(
            "GET ae={ae:?} status={} cl={:?} cr={:?} loc={:?}",
            resp.status(),
            resp.headers().get("content-length"),
            resp.headers().get("content-range"),
            resp.headers().get("location")
        ),
        Err(e) => println!("GET ae={ae:?} err: {e}"),
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let url = std::env::args().nth(1).expect("需要 URL 参数");
    let http = HttpClient::new(ClientOptions::default()).expect("client");
    let client = http.probe_client().expect("probe client");
    let ua = http
        .default_headers()
        .get("user-agent")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("<none>")
        .to_owned();
    let referer = http
        .default_headers()
        .get("referer")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("<none>")
        .to_owned();
    println!("ua={ua}\nreferer={referer}");

    get_range(&client, &url, None).await;
    get_range(&client, &url, Some("identity")).await;
    get_range(&client, &url, Some("gzip")).await;

    // HEAD 对照
    match client.head(&url).send().await {
        Ok(resp) => println!("HEAD status={}", resp.status()),
        Err(e) => println!("HEAD err: {e}"),
    }
}
