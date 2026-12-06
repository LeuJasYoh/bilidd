//! bilidd M0 受控烟测工具（A 组：匿名，无需账号）。
//!
//! 纪律：顺序执行、每请求间隔 >=1.5s、单轮总请求数有上限；
//! 遇 -352/-412/HTTP 412 立即停止本轮。只读公开接口，不碰 DRM/付费。
//! 用法：probe <子命令> [参数]，见 main 末尾帮助。

use protocol::wbi::{enc_wbi, wbi_keys_from_nav};
use serde_json::Value;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/147.0.0.0 Safari/537.36 Edg/147.0.0.0";
const REFERER: &str = "https://www.bilibili.com";
const GAP_MS: u64 = 1600;
const MAX_REQ: usize = 30;

struct Ctx {
    agent: ureq::Agent,
    count: usize,
    stopped: bool,
    last_baseurl: Option<String>,
    cookie: Option<String>,
}

impl Ctx {
    fn new() -> Self {
        let ua = std::env::var("PROBE_UA").unwrap_or_else(|_| UA.to_string());
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(15))
            .timeout(Duration::from_secs(20))
            .user_agent(&ua)
            .build();
        Self {
            agent,
            count: 0,
            stopped: false,
            last_baseurl: None,
            cookie: None,
        }
    }

    fn gap(&self) {
        if self.count > 0 {
            std::thread::sleep(Duration::from_millis(GAP_MS));
        }
    }

    /// 顺序 GET，返回 (http_status, body_text)。遇风控置 stopped。
    fn get(&mut self, url: &str, extra: &[(&str, &str)]) -> Option<(u16, String)> {
        if self.stopped {
            eprintln!("[STOP] 已触发风控，跳过后续请求");
            return None;
        }
        if self.count >= MAX_REQ {
            eprintln!("[STOP] 达到单轮请求上限 {MAX_REQ}");
            self.stopped = true;
            return None;
        }
        self.gap();
        self.count += 1;
        let mut req = self.agent.get(url).set("Referer", REFERER);
        for (k, v) in extra {
            req = req.set(k, v);
        }
        if let Some(ck) = &self.cookie {
            req = req.set("Cookie", ck);
        }
        match req.call() {
            Ok(resp) => {
                let status = resp.status();
                let body = resp.into_string().unwrap_or_default();
                self.inspect(url, status, &body);
                Some((status, body))
            }
            Err(ureq::Error::Status(status, resp)) => {
                let body = resp.into_string().unwrap_or_default();
                self.inspect(url, status, &body);
                Some((status, body))
            }
            Err(e) => {
                eprintln!("[ERR] {url} 传输错误: {e}");
                None
            }
        }
    }

    fn inspect(&mut self, url: &str, status: u16, body: &str) {
        let short = &url[..url.len().min(90)];
        let code = serde_json::from_str::<Value>(body)
            .ok()
            .and_then(|v| v.get("code").and_then(|c| c.as_i64()));
        println!("[{status}] code={code:?} {short}");
        // 风控熔断：HTTP 412 或业务码 -352/-412
        if status == 412 || code == Some(-352) || code == Some(-412) {
            eprintln!("[RISK] 触发风控（status={status} code={code:?}），停止本轮");
            self.stopped = true;
        }
        // v_voucher 检测（code=0 也可能带）
        if let Ok(v) = serde_json::from_str::<Value>(body) {
            if let Some(voucher) = v.pointer("/data/v_voucher").and_then(|x| x.as_str()) {
                println!("  [VOUCHER] {voucher}");
            }
        }
    }

    /// 取 WBI 密钥（匿名 nav），返回 (img, sub)。
    fn wbi_keys(&mut self) -> Option<(String, String)> {
        let (_, body) = self.get("https://api.bilibili.com/x/web-interface/nav", &[])?;
        let v: Value = serde_json::from_str(&body).ok()?;
        let data = v.get("data")?;
        wbi_keys_from_nav(data)
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// 从 playurl 响应里提取首条视频 baseUrl 与 deadline。
fn summarize_playurl(c: &mut Ctx, body: &str) {
    let v: Value = match serde_json::from_str(body) {
        Ok(v) => v,
        Err(_) => return,
    };
    let data = match v.get("data") {
        Some(d) => d,
        None => return,
    };
    if let Some(q) = data.get("accept_quality") {
        println!("  accept_quality={q}");
    }
    if let Some(video) = data.pointer("/dash/video").and_then(|x| x.as_array()) {
        println!("  dash.video 条数={}", video.len());
        for it in video.iter().take(3) {
            let id = it.get("id").and_then(|x| x.as_u64());
            let codecs = it.get("codecs").and_then(|x| x.as_str());
            let bw = it.get("bandwidth").and_then(|x| x.as_u64());
            println!("    id={id:?} codecs={codecs:?} bandwidth={bw:?}");
        }
        if let Some(first) = video.first() {
            if let Some(u) = first.get("baseUrl").and_then(|x| x.as_str()) {
                print_url_deadline(u);
                if std::env::var("DUMP_URL").is_ok() {
                    println!("FULL_URL={u}");
                }
                c.last_baseurl = Some(u.to_string());
            }
        }
    }
    if let Some(durl) = data.get("durl").and_then(|x| x.as_array()) {
        println!("  durl 条数={}", durl.len());
        if let Some(u) = durl
            .first()
            .and_then(|d| d.get("url"))
            .and_then(|x| x.as_str())
        {
            print_url_deadline(u);
            c.last_baseurl = Some(u.to_string());
        }
    }
}

fn print_url_deadline(u: &str) {
    if let Ok(parsed) = url::Url::parse(u) {
        let host = parsed.host_str().unwrap_or("?");
        let deadline = parsed
            .query_pairs()
            .find(|(k, _)| k == "deadline")
            .map(|(_, v)| v.to_string());
        let remain = deadline
            .as_ref()
            .and_then(|d| d.parse::<u64>().ok())
            .map(|d| d as i64 - now_secs() as i64);
        println!("  baseUrl host={host} deadline={deadline:?} 剩余秒={remain:?}");
    }
}

fn cmd_nav(c: &mut Ctx) {
    if let Some((_, body)) = c.get("https://api.bilibili.com/x/web-interface/nav", &[]) {
        if let Ok(v) = serde_json::from_str::<Value>(&body) {
            println!("  isLogin={:?}", v.pointer("/data/isLogin"));
            if let Some((img, sub)) = v.get("data").and_then(wbi_keys_from_nav) {
                println!("  wbi img={img} sub={sub}");
            }
        }
    }
}

fn cmd_spi(c: &mut Ctx) {
    if let Some((_, body)) = c.get("https://api.bilibili.com/x/frontend/finger/spi", &[]) {
        if let Ok(v) = serde_json::from_str::<Value>(&body) {
            println!("  b_3={:?}", v.pointer("/data/b_3"));
            println!("  b_4={:?}", v.pointer("/data/b_4"));
        }
    }
}

fn cmd_ticket(c: &mut Ctx) {
    let ts = now_secs();
    let hexsign = protocol::hexsign(ts);
    let url = format!(
        "https://api.bilibili.com/bapis/bilibili.api.ticket.v1.Ticket/GenWebTicket?key_id=ec02&hexsign={hexsign}&context%5Bts%5D={ts}&csrf="
    );
    // GenWebTicket 是 POST（参数全在 query，body 空）
    c.gap();
    c.count += 1;
    match c.agent.post(&url).set("Referer", REFERER).call() {
        Ok(resp) => {
            let status = resp.status();
            let body = resp.into_string().unwrap_or_default();
            c.inspect(&url, status, &body);
            if let Ok(v) = serde_json::from_str::<Value>(&body) {
                println!(
                    "  ticket={:?}",
                    v.pointer("/data/ticket")
                        .and_then(|x| x.as_str())
                        .map(|s| &s[..s.len().min(24)])
                );
                println!(
                    "  ttl={:?} created_at={:?}",
                    v.pointer("/data/ttl"),
                    v.pointer("/data/created_at")
                );
            }
        }
        Err(ureq::Error::Status(status, resp)) => {
            let body = resp.into_string().unwrap_or_default();
            c.inspect(&url, status, &body);
        }
        Err(e) => eprintln!("[ERR] ticket: {e}"),
    }
}

/// playurl 对照：mode = old | wbi-signed | wbi-unsigned
fn cmd_playurl(c: &mut Ctx, bvid: &str, cid: &str, mode: &str) {
    let base_params = vec![
        ("bvid".to_string(), bvid.to_string()),
        ("cid".to_string(), cid.to_string()),
        ("fnval".to_string(), "4048".to_string()),
        ("fnver".to_string(), "0".to_string()),
        ("fourk".to_string(), "1".to_string()),
    ];
    let (path, query) = match mode {
        "old" => ("/x/player/playurl", build_plain(&base_params)),
        "wbi-unsigned" => ("/x/player/wbi/playurl", build_plain(&base_params)),
        "wbi-signed" => {
            let keys = match c.wbi_keys() {
                Some(k) => k,
                None => {
                    eprintln!("无法取 WBI 密钥");
                    return;
                }
            };
            let signed = match enc_wbi(&base_params, &keys.0, &keys.1, now_secs()) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("签名失败: {e}");
                    return;
                }
            };
            ("/x/player/wbi/playurl", signed.query())
        }
        "wbi-badsig" => {
            let keys = match c.wbi_keys() {
                Some(k) => k,
                None => {
                    eprintln!("无法取 WBI 密钥");
                    return;
                }
            };
            let mut signed = match enc_wbi(&base_params, &keys.0, &keys.1, now_secs()) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("签名失败: {e}");
                    return;
                }
            };
            // 故意翻转 w_rid 末位字符，观察签名失败的响应形态
            let last = signed.w_rid.pop().unwrap();
            let flipped = if last == '0' { '1' } else { '0' };
            signed.w_rid.push(flipped);
            ("/x/player/wbi/playurl", signed.query())
        }
        _ => {
            eprintln!("未知 mode: {mode}");
            return;
        }
    };
    let url = format!("https://api.bilibili.com{path}?{query}");
    println!("== playurl mode={mode} ==");
    if let Some((_, body)) = c.get(&url, &[]) {
        summarize_playurl(c, &body);
        if let Some(u) = &c.last_baseurl {
            let _ = std::fs::create_dir_all("../.m0-cache");
            let _ = std::fs::write("../.m0-cache/last_baseurl.txt", u);
        }
    }
}

fn build_plain(params: &[(String, String)]) -> String {
    params
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&")
}

/// view 对照：mode = old | wbi-signed | wbi-unsigned
fn cmd_view(c: &mut Ctx, bvid: &str, mode: &str) {
    let params = vec![("bvid".to_string(), bvid.to_string())];
    let (path, query) = match mode {
        "old" => ("/x/web-interface/view", build_plain(&params)),
        "wbi-unsigned" => ("/x/web-interface/wbi/view", build_plain(&params)),
        "wbi-signed" => {
            let keys = match c.wbi_keys() {
                Some(k) => k,
                None => {
                    eprintln!("无法取 WBI 密钥");
                    return;
                }
            };
            let signed = match enc_wbi(&params, &keys.0, &keys.1, now_secs()) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("签名失败: {e}");
                    return;
                }
            };
            ("/x/web-interface/wbi/view", signed.query())
        }
        _ => {
            eprintln!("未知 mode: {mode}");
            return;
        }
    };
    let url = format!("https://api.bilibili.com{path}?{query}");
    println!("== view mode={mode} ==");
    if let Some((_, body)) = c.get(&url, &[]) {
        if let Ok(v) = serde_json::from_str::<Value>(&body) {
            println!("  title={:?}", v.pointer("/data/title"));
            println!(
                "  cid={:?} pages={:?}",
                v.pointer("/data/cid"),
                v.pointer("/data/pages")
                    .and_then(|p| p.as_array())
                    .map(|a| a.len())
            );
        }
    }
}

/// CDN Range 探测：probe cdn <url> [mirror_host]
fn cmd_cdn(c: &mut Ctx, url: &str, mirror: Option<&str>) {
    let target = match mirror {
        Some(host) => match url::Url::parse(url) {
            Ok(mut u) => {
                let _ = u.set_host(Some(host));
                u.to_string()
            }
            Err(e) => {
                eprintln!("URL 解析失败: {e}");
                return;
            }
        },
        None => url.to_string(),
    };
    println!("== cdn range 探测 mirror={mirror:?} ==");
    c.gap();
    c.count += 1;
    match c
        .agent
        .get(&target)
        .set("Referer", REFERER)
        .set("Range", "bytes=0-1023")
        .call()
    {
        Ok(resp) => {
            let status = resp.status();
            let cr = resp.header("Content-Range").map(|s| s.to_string());
            let cl = resp.header("Content-Length").map(|s| s.to_string());
            let ct = resp.header("Content-Type").map(|s| s.to_string());
            println!("[{status}] Content-Range={cr:?} Content-Length={cl:?} Content-Type={ct:?}");
            if status == 412 {
                c.stopped = true;
            }
        }
        Err(ureq::Error::Status(status, resp)) => {
            let ct = resp.header("Content-Type").map(|s| s.to_string());
            println!("[{status}] Content-Type={ct:?}（非 2xx）");
            if status == 412 {
                c.stopped = true;
            }
        }
        Err(e) => eprintln!("[ERR] cdn: {e}"),
    }
}

/// A 组套件：单进程顺序执行，跨请求间隔生效。
fn cmd_suite(c: &mut Ctx, bvid: &str) {
    println!("===== A 组烟测 suite bvid={bvid} =====");
    let mut cid = String::new();
    let url = format!("https://api.bilibili.com/x/web-interface/view?bvid={bvid}");
    println!("== view mode=old ==");
    if let Some((_, body)) = c.get(&url, &[]) {
        if let Ok(v) = serde_json::from_str::<Value>(&body) {
            println!("  title={:?}", v.pointer("/data/title"));
            if let Some(x) = v.pointer("/data/cid").and_then(|x| x.as_u64()) {
                cid = x.to_string();
            }
            println!("  cid={cid}");
        }
    }
    if cid.is_empty() {
        eprintln!("取不到 cid，终止 suite");
        return;
    }
    cmd_nav(c);
    cmd_spi(c);
    cmd_ticket(c);
    cmd_playurl(c, bvid, &cid, "old");
    cmd_playurl(c, bvid, &cid, "wbi-unsigned");
    cmd_playurl(c, bvid, &cid, "wbi-signed");
    cmd_view(c, bvid, "wbi-unsigned");
    cmd_view(c, bvid, "wbi-signed");
    if let Some(u) = c.last_baseurl.clone() {
        cmd_cdn(c, &u, None);
        cmd_cdn(c, &u, Some("upos-sz-mirrorcos.bilivideo.com"));
        let _ = std::fs::create_dir_all("../.m0-cache");
        let _ = std::fs::write("../.m0-cache/last_baseurl.txt", &u);
    }
    println!("===== suite 结束 =====");
}

// ---------- B 组：登录态实测 ----------

const CACHE: &str = "../.m0-cache";

const BILI_PUBKEY_PEM: &str = "-----BEGIN PUBLIC KEY-----\nMIGfMA0GCSqGSIb3DQEBAQUAA4GNADCBiQKBgQDLgd2OAkcGVtoE3ThUREbio0Eg\nUc/prcajMKXvkCKFCWhJYJcLkcM2DKKcSeFpD/j6Boy538YXnR6VhcuUJOhH2x71\nnzPjfdTcqMz7djHum0qSZA0AyCBDABUqCrfNgCiJ00Ra7GmRj+YCK1NJEuewlb40\nJNrRuoEUXpabUzGB8QIDAQAB\n-----END PUBLIC KEY-----";

fn mask(s: &str) -> String {
    if s.len() <= 8 {
        format!("**(len={})", s.len())
    } else {
        format!("{}…(len={})", &s[..6], s.len())
    }
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

fn load_creds() -> Option<Value> {
    let text = std::fs::read_to_string(format!("{CACHE}/creds.json")).ok()?;
    serde_json::from_str(&text).ok()
}

fn cookie_header(creds: &Value) -> String {
    creds
        .get("cookies")
        .and_then(|c| c.as_object())
        .map(|m| {
            m.iter()
                .map(|(k, v)| format!("{k}={}", v.as_str().unwrap_or("")))
                .collect::<Vec<_>>()
                .join("; ")
        })
        .unwrap_or_default()
}

fn parse_set_cookies(resp: &ureq::Response) -> Vec<(String, String)> {
    resp.all("Set-Cookie")
        .iter()
        .filter_map(|h| {
            let first = h.split(';').next()?.trim();
            let (k, v) = first.split_once('=')?;
            Some((k.to_string(), v.to_string()))
        })
        .collect()
}

/// 不计入 MAX_REQ 的裸 GET（扫码轮询是B站预期的正常高频行为）。
fn raw_get(
    c: &Ctx,
    url: &str,
    cookie: Option<&str>,
) -> Option<(u16, String, Vec<(String, String)>)> {
    let mut req = c.agent.get(url).set("Referer", REFERER);
    if let Some(ck) = cookie {
        req = req.set("Cookie", ck);
    }
    match req.call() {
        Ok(resp) => {
            let s = resp.status();
            let sc = parse_set_cookies(&resp);
            let b = resp.into_string().unwrap_or_default();
            Some((s, b, sc))
        }
        Err(ureq::Error::Status(s, resp)) => {
            let sc = parse_set_cookies(&resp);
            let b = resp.into_string().unwrap_or_default();
            Some((s, b, sc))
        }
        Err(e) => {
            eprintln!("[ERR] {e}");
            None
        }
    }
}

fn raw_post_form(
    c: &Ctx,
    url: &str,
    cookie: Option<&str>,
    form: &[(&str, String)],
) -> Option<(u16, String, Vec<(String, String)>)> {
    let mut req = c.agent.post(url).set("Referer", REFERER);
    if let Some(ck) = cookie {
        req = req.set("Cookie", ck);
    }
    let pairs: Vec<(&str, &str)> = form.iter().map(|(k, v)| (*k, v.as_str())).collect();
    match req.send_form(&pairs) {
        Ok(resp) => {
            let s = resp.status();
            let sc = parse_set_cookies(&resp);
            let b = resp.into_string().unwrap_or_default();
            Some((s, b, sc))
        }
        Err(ureq::Error::Status(s, resp)) => {
            let sc = parse_set_cookies(&resp);
            let b = resp.into_string().unwrap_or_default();
            Some((s, b, sc))
        }
        Err(e) => {
            eprintln!("[ERR] {e}");
            None
        }
    }
}

fn nav_check(c: &Ctx, label: &str, cookie: &str) {
    if let Some((_, body, _)) = raw_get(
        c,
        "https://api.bilibili.com/x/web-interface/nav",
        Some(cookie),
    ) {
        if let Ok(v) = serde_json::from_str::<Value>(&body) {
            println!(
                "  [{label}] code={:?} isLogin={:?} uname={:?}",
                v.get("code"),
                v.pointer("/data/isLogin"),
                v.pointer("/data/uname")
            );
        }
    }
}

/// correspondPath = lowercase_hex(RSA-OAEP-SHA256(pubkey, "refresh_{ts_ms}"))
fn correspond_path(ts_ms: i64) -> String {
    use rsa::pkcs8::DecodePublicKey;
    let key = rsa::RsaPublicKey::from_public_key_pem(BILI_PUBKEY_PEM).expect("pem parse");
    let padding = rsa::Oaep::new::<sha2::Sha256>();
    let msg = format!("refresh_{ts_ms}");
    let mut rng = rand::thread_rng();
    let enc = key
        .encrypt(&mut rng, padding, msg.as_bytes())
        .expect("rsa encrypt");
    enc.iter().map(|b| format!("{b:02x}")).collect()
}

fn extract_1name(html: &str) -> Option<String> {
    let marker = "id=\"1-name\">";
    let start = html.find(marker)? + marker.len();
    let end = html[start..].find("</div>")? + start;
    let s = html[start..end].trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

/// B1：扫码登录全流程。生成二维码 PNG → 轮询 → 收割 Set-Cookie + refresh_token。
fn cmd_login(c: &mut Ctx) {
    let (_, body) = match c.get(
        "https://passport.bilibili.com/x/passport-login/web/qrcode/generate",
        &[],
    ) {
        Some(x) => x,
        None => return,
    };
    let v: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    let url = v
        .pointer("/data/url")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let key = v
        .pointer("/data/qrcode_key")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    if url.is_empty() || key.is_empty() {
        eprintln!("generate 失败: {body}");
        return;
    }
    let code = qrcode::QrCode::new(url.as_bytes()).expect("qr encode");
    let img = code
        .render::<image::Luma<u8>>()
        .min_dimensions(280, 280)
        .quiet_zone(true)
        .build();
    let _ = std::fs::create_dir_all(CACHE);
    img.save(format!("{CACHE}/qr.png")).expect("save qr");
    println!("QR_PNG={CACHE}/qr.png");
    println!("请在 170 秒内用B站 App 扫码并确认");
    let start = std::time::Instant::now();
    let mut scanned_reported = false;
    loop {
        if start.elapsed().as_secs() > 170 {
            eprintln!("LOGIN_TIMEOUT 二维码超时");
            return;
        }
        std::thread::sleep(Duration::from_secs(2));
        let poll_url = format!(
            "https://passport.bilibili.com/x/passport-login/web/qrcode/poll?qrcode_key={key}"
        );
        let (_, pbody, sc) = match raw_get(c, &poll_url, None) {
            Some(x) => x,
            None => continue,
        };
        let pv: Value = serde_json::from_str(&pbody).unwrap_or(Value::Null);
        let dcode = pv
            .pointer("/data/code")
            .and_then(|x| x.as_i64())
            .unwrap_or(-999);
        match dcode {
            86101 => {}
            86090 => {
                if !scanned_reported {
                    println!("SCANNED 已扫码，请在手机上确认");
                    scanned_reported = true;
                }
            }
            86038 => {
                eprintln!("QR_EXPIRED 二维码已失效");
                return;
            }
            0 => {
                let rt = pv
                    .pointer("/data/refresh_token")
                    .and_then(|x| x.as_str())
                    .unwrap_or("");
                let mut cookies = serde_json::Map::new();
                for (k, val) in &sc {
                    cookies.insert(k.clone(), Value::String(val.clone()));
                }
                println!("LOGIN_OK");
                println!(
                    "  Set-Cookie keys={:?}",
                    sc.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>()
                );
                for (k, val) in &sc {
                    println!("  {k}={}", mask(val));
                }
                println!("  refresh_token={}", mask(rt));
                let creds = serde_json::json!({
                    "cookies": cookies,
                    "refresh_token": rt,
                    "obtained_at": now_secs(),
                });
                let _ = std::fs::create_dir_all(CACHE);
                std::fs::write(
                    format!("{CACHE}/creds.json"),
                    serde_json::to_string_pretty(&creds).unwrap(),
                )
                .unwrap();
                println!("CREDS_SAVED");
                return;
            }
            _ => println!("poll data.code={dcode}"),
        }
    }
}

/// B2：登录态 playurl 签名强制对照 + 账号画质上限。
fn cmd_b2(c: &mut Ctx) {
    let creds = match load_creds() {
        Some(x) => x,
        None => {
            eprintln!("无凭证，先跑 login");
            return;
        }
    };
    c.cookie = Some(cookie_header(&creds));
    println!("== B2 登录态对照 ==");
    if let Some((_, body)) = c.get("https://api.bilibili.com/x/web-interface/nav", &[]) {
        if let Ok(v) = serde_json::from_str::<Value>(&body) {
            println!(
                "  isLogin={:?} uname={:?}",
                v.pointer("/data/isLogin"),
                v.pointer("/data/uname")
            );
        }
    }
    cmd_playurl(c, "BV1xx411c7mD", "62131", "old");
    cmd_playurl(c, "BV1xx411c7mD", "62131", "wbi-unsigned");
    cmd_playurl(c, "BV1xx411c7mD", "62131", "wbi-signed");
    cmd_playurl(c, "BV1xx411c7mD", "62131", "wbi-badsig");
}

/// B3：cookie 刷新四步 + B3a 旧 SESSDATA 失效时序 + B4a 时间源对照。
fn cmd_b3(c: &mut Ctx) {
    let creds = match load_creds() {
        Some(x) => x,
        None => {
            eprintln!("无凭证，先跑 login");
            return;
        }
    };
    let cookies = creds["cookies"].as_object().cloned().unwrap_or_default();
    let get_ck = |k: &str| {
        cookies
            .get(k)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let sessdata = get_ck("SESSDATA");
    let bili_jct = get_ck("bili_jct");
    let old_rt = creds["refresh_token"].as_str().unwrap_or("").to_string();
    let ck = cookie_header(&creds);
    if sessdata.is_empty() || old_rt.is_empty() {
        eprintln!("凭证缺 SESSDATA 或 refresh_token");
        return;
    }
    println!("== B3 cookie 刷新四步 ==");

    // 步骤 1：cookie/info
    let info_url =
        format!("https://passport.bilibili.com/x/passport-login/web/cookie/info?csrf={bili_jct}");
    let (_, ibody, _) = match raw_get(c, &info_url, Some(&ck)) {
        Some(x) => x,
        None => return,
    };
    let iv: Value = serde_json::from_str(&ibody).unwrap_or(Value::Null);
    let icode = iv.get("code").and_then(|x| x.as_i64()).unwrap_or(-999);
    let refresh = iv.pointer("/data/refresh").and_then(|x| x.as_bool());
    let server_ts = iv
        .pointer("/data/timestamp")
        .and_then(|x| x.as_i64())
        .unwrap_or(0);
    let local_ms = now_millis();
    println!("B3-1 cookie/info: code={icode} refresh={refresh:?} server_ts={server_ts} local_ms={local_ms} diff_ms={}", local_ms - server_ts);
    if icode == -101 {
        eprintln!("未登录，终止");
        return;
    }

    // 步骤 2：correspondPath → refresh_csrf（B4a：先用服务端 ts，404 则用本地 ts 重试）
    let mut refresh_csrf: Option<String> = None;
    for (label, ts) in [("server_ts", server_ts), ("local_ms", local_ms)] {
        if ts <= 0 {
            continue;
        }
        let path = correspond_path(ts);
        let curl = format!("https://www.bilibili.com/correspond/1/{path}");
        match raw_get(c, &curl, Some(&ck)) {
            Some((status, html, _)) => {
                refresh_csrf = extract_1name(&html);
                println!(
                    "B3-2 correspond[{label}]: status={status} path_len={} refresh_csrf={:?}",
                    path.len(),
                    refresh_csrf.as_deref().map(mask)
                );
                if refresh_csrf.is_some() {
                    break;
                }
            }
            None => continue,
        }
    }
    let refresh_csrf = match refresh_csrf {
        Some(x) => x,
        None => {
            eprintln!("两种时间源都取不到 refresh_csrf，终止");
            return;
        }
    };

    // 步骤 3：cookie/refresh（备份旧 token）
    let old_token_backup = old_rt.clone();
    let rform = vec![
        ("csrf", bili_jct.clone()),
        ("refresh_csrf", refresh_csrf),
        ("source", "main_web".to_string()),
        ("refresh_token", old_rt.clone()),
    ];
    let (_, rbody, rsc) = match raw_post_form(
        c,
        "https://passport.bilibili.com/x/passport-login/web/cookie/refresh",
        Some(&ck),
        &rform,
    ) {
        Some(x) => x,
        None => return,
    };
    let rv: Value = serde_json::from_str(&rbody).unwrap_or(Value::Null);
    let rcode = rv.get("code").and_then(|x| x.as_i64()).unwrap_or(-999);
    let new_rt = rv
        .pointer("/data/refresh_token")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    println!(
        "B3-3 cookie/refresh: code={rcode} message={:?}",
        rv.get("message")
    );
    println!(
        "  新 Set-Cookie keys={:?}",
        rsc.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>()
    );
    for (k, val) in &rsc {
        println!("  {k}={}", mask(val));
    }
    println!("  new_refresh_token={}", mask(&new_rt));
    if rcode != 0 || new_rt.is_empty() {
        eprintln!("刷新失败，保留旧凭证，终止（旧 token 未动）");
        return;
    }

    // 合并新凭证（保留 buvid3 等非刷新键）
    let mut new_cookies = cookies.clone();
    for (k, val) in &rsc {
        new_cookies.insert(k.clone(), Value::String(val.clone()));
    }
    let new_jct = new_cookies
        .get("bili_jct")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let new_sessdata = new_cookies
        .get("SESSDATA")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let new_ck = new_cookies
        .iter()
        .map(|(k, v)| format!("{k}={}", v.as_str().unwrap_or("")))
        .collect::<Vec<_>>()
        .join("; ");

    // B3a（confirm 前）：旧 SESSDATA 是否仍有效
    nav_check(
        c,
        "B3a confirm前 旧SESSDATA",
        &format!("SESSDATA={sessdata}"),
    );

    // 步骤 4：confirm/refresh（新 bili_jct + 旧 token）
    let cform = vec![
        ("csrf", new_jct),
        ("refresh_token", old_token_backup.clone()),
    ];
    let (_, cbody, _) = match raw_post_form(
        c,
        "https://passport.bilibili.com/x/passport-login/web/confirm/refresh",
        Some(&new_ck),
        &cform,
    ) {
        Some(x) => x,
        None => return,
    };
    let cv: Value = serde_json::from_str(&cbody).unwrap_or(Value::Null);
    println!(
        "B3-4 confirm/refresh: code={:?} message={:?}",
        cv.get("code"),
        cv.get("message")
    );

    // B3a（confirm 后）：旧 SESSDATA vs 新凭证
    nav_check(
        c,
        "B3a confirm后 旧SESSDATA",
        &format!("SESSDATA={sessdata}"),
    );
    nav_check(c, "B3a confirm后 新凭证", &new_ck);
    let _ = new_sessdata;

    // 原子落地新凭证
    let new_creds = serde_json::json!({
        "cookies": new_cookies,
        "refresh_token": new_rt,
        "obtained_at": now_secs(),
        "refreshed_from": old_token_backup,
    });
    let tmp = format!("{CACHE}/creds.json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(&new_creds).unwrap()).unwrap();
    std::fs::rename(&tmp, format!("{CACHE}/creds.json")).unwrap();
    println!("NEW_CREDS_SAVED（原子替换）");
}

/// 全画质 dump：container = "data"（投稿）或 "result"（番剧）。
fn dump_quality(v: &Value, container: &str) {
    let d = match v.get(container) {
        Some(x) => x,
        None => {
            println!(
                "  无 {container} 节点, code={:?} message={:?}",
                v.get("code"),
                v.get("message")
            );
            return;
        }
    };
    println!("  accept_quality={:?}", d.get("accept_quality"));
    println!("  accept_description={:?}", d.get("accept_description"));
    if let Some(sf) = d.get("support_formats").and_then(|x| x.as_array()) {
        for f in sf {
            println!(
                "  support: qn={:?} desc={:?} codecs={:?}",
                f.get("quality"),
                f.get("new_description"),
                f.get("codecs")
            );
        }
    }
    if let Some(video) = d.pointer("/dash/video").and_then(|x| x.as_array()) {
        for it in video {
            println!(
                "  video id={:?} codecid={:?} codecs={:?} {:?}x{:?} fps={:?} bw={:?}",
                it.get("id"),
                it.get("codecid"),
                it.get("codecs"),
                it.get("width"),
                it.get("height"),
                it.get("frameRate"),
                it.get("bandwidth")
            );
        }
    }
    if let Some(audio) = d.pointer("/dash/audio").and_then(|x| x.as_array()) {
        for it in audio {
            println!(
                "  audio id={:?} codecs={:?} bw={:?}",
                it.get("id"),
                it.get("codecs"),
                it.get("bandwidth")
            );
        }
    }
    if let Some(flac) = d.pointer("/dash/flac") {
        if !flac.is_null() {
            if let Some(a) = flac.get("audio") {
                println!(
                    "  flac.audio id={:?} codecs={:?} bw={:?}",
                    a.get("id"),
                    a.get("codecs"),
                    a.get("bandwidth")
                );
            }
        }
    }
    if let Some(arr) = d.pointer("/dash/dolby/audio").and_then(|x| x.as_array()) {
        for a in arr {
            println!(
                "  dolby.audio id={:?} codecs={:?} bw={:?}",
                a.get("id"),
                a.get("codecs"),
                a.get("bandwidth")
            );
        }
    }
    println!(
        "  is_drm={:?} drm_tech_type={:?}",
        d.get("is_drm"),
        d.get("drm_tech_type")
    );
}

/// hq：现代视频全画质实测（大会员账号）。不带 bvid 则从排行榜取第一个。
fn cmd_hq(c: &mut Ctx, bvid_arg: Option<&str>) {
    let creds = match load_creds() {
        Some(x) => x,
        None => {
            eprintln!("无凭证");
            return;
        }
    };
    c.cookie = Some(cookie_header(&creds));
    let bvid = match bvid_arg {
        Some(b) => b.to_string(),
        None => {
            let (_, body) = match c.get("https://api.bilibili.com/x/web-interface/ranking/v2", &[])
            {
                Some(x) => x,
                None => return,
            };
            let v: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            match v
                .pointer("/data/list")
                .and_then(|x| x.as_array())
                .and_then(|a| a.first())
                .and_then(|it| it.get("bvid"))
                .and_then(|x| x.as_str())
            {
                Some(b) => b.to_string(),
                None => {
                    eprintln!("排行榜取不到 bvid");
                    return;
                }
            }
        }
    };
    let (_, vbody) = match c.get(
        &format!("https://api.bilibili.com/x/web-interface/view?bvid={bvid}"),
        &[],
    ) {
        Some(x) => x,
        None => return,
    };
    let vv: Value = serde_json::from_str(&vbody).unwrap_or(Value::Null);
    let cid = vv
        .pointer("/data/cid")
        .and_then(|x| x.as_u64())
        .unwrap_or(0);
    println!(
        "== hq bvid={bvid} title={:?} cid={cid} ==",
        vv.pointer("/data/title")
    );
    if cid == 0 {
        return;
    }
    let params = vec![
        ("bvid".to_string(), bvid.clone()),
        ("cid".to_string(), cid.to_string()),
        ("fnval".to_string(), "4048".to_string()),
        ("fnver".to_string(), "0".to_string()),
        ("fourk".to_string(), "1".to_string()),
        ("qn".to_string(), "127".to_string()),
    ];
    let keys = match c.wbi_keys() {
        Some(k) => k,
        None => return,
    };
    let signed = match enc_wbi(&params, &keys.0, &keys.1, now_secs()) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{e}");
            return;
        }
    };
    let url = format!(
        "https://api.bilibili.com/x/player/wbi/playurl?{}",
        signed.query()
    );
    if let Some((_, body)) = c.get(&url, &[]) {
        let pv: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        dump_quality(&pv, "data");
    }
}

/// pgc：番剧/影视取流实测。season_id → 首集 → pgc playurl（fnval=143312，不签名，result 信封）。
fn cmd_pgc(c: &mut Ctx, ssid: &str) {
    let creds = match load_creds() {
        Some(x) => x,
        None => {
            eprintln!("无凭证");
            return;
        }
    };
    c.cookie = Some(cookie_header(&creds));
    let (_, body) = match c.get(
        &format!("https://api.bilibili.com/pgc/view/web/season?season_id={ssid}"),
        &[],
    ) {
        Some(x) => x,
        None => return,
    };
    let v: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    println!(
        "== pgc season={ssid} title={:?} ==",
        v.pointer("/result/title")
    );
    let ep = match v
        .pointer("/result/episodes")
        .and_then(|x| x.as_array())
        .and_then(|a| a.first())
    {
        Some(e) => e.clone(),
        None => {
            eprintln!(
                "无 episodes, code={:?} message={:?}",
                v.get("code"),
                v.get("message")
            );
            return;
        }
    };
    let ep_id = ep.get("id").and_then(|x| x.as_u64()).unwrap_or(0);
    let bvid = ep.get("bvid").and_then(|x| x.as_str()).unwrap_or("");
    let cid = ep.get("cid").and_then(|x| x.as_u64()).unwrap_or(0);
    println!(
        "  ep0: ep_id={ep_id} bvid={bvid} cid={cid} badge={:?} title={:?}",
        ep.get("badge"),
        ep.get("title")
    );
    let url = format!("https://api.bilibili.com/pgc/player/web/playurl?bvid={bvid}&cid={cid}&ep_id={ep_id}&fnval=143312&fnver=0&fourk=1&qn=127");
    if let Some((_, pbody)) = c.get(&url, &[]) {
        let pv: Value = serde_json::from_str(&pbody).unwrap_or(Value::Null);
        println!(
            "  pgc playurl code={:?} message={:?}",
            pv.get("code"),
            pv.get("message")
        );
        dump_quality(&pv, "result");
    }
}

/// music：音乐区排行榜取首个视频，重点看 Hi-Res/杜比音频。
fn cmd_music(c: &mut Ctx) {
    let creds = match load_creds() {
        Some(x) => x,
        None => {
            eprintln!("无凭证");
            return;
        }
    };
    c.cookie = Some(cookie_header(&creds));
    let (_, body) = match c.get(
        "https://api.bilibili.com/x/web-interface/ranking/v2?rid=3&type=all",
        &[],
    ) {
        Some(x) => x,
        None => return,
    };
    let v: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    let bvid = match v
        .pointer("/data/list")
        .and_then(|x| x.as_array())
        .and_then(|a| a.first())
        .and_then(|it| it.get("bvid"))
        .and_then(|x| x.as_str())
    {
        Some(b) => b.to_string(),
        None => {
            eprintln!("音乐排行榜取不到 bvid");
            return;
        }
    };
    cmd_hq(c, Some(&bvid));
}

/// scanmusic：扫描音乐榜前 5 个视频，找真正带 Hi-Res(flac)/杜比音频的源。
fn cmd_scanmusic(c: &mut Ctx, rid: &str) {
    let creds = match load_creds() {
        Some(x) => x,
        None => {
            eprintln!("无凭证");
            return;
        }
    };
    c.cookie = Some(cookie_header(&creds));
    let (_, body) = match c.get(
        &format!("https://api.bilibili.com/x/web-interface/ranking/v2?rid={rid}&type=all"),
        &[],
    ) {
        Some(x) => x,
        None => return,
    };
    let v: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    let list = match v.pointer("/data/list").and_then(|x| x.as_array()) {
        Some(a) => a.clone(),
        None => {
            eprintln!("无榜单");
            return;
        }
    };
    let keys = match c.wbi_keys() {
        Some(k) => k,
        None => return,
    };
    for (i, it) in list.iter().take(5).enumerate() {
        let bvid = match it.get("bvid").and_then(|x| x.as_str()) {
            Some(b) => b,
            None => continue,
        };
        let (_, vb) = match c.get(
            &format!("https://api.bilibili.com/x/web-interface/view?bvid={bvid}"),
            &[],
        ) {
            Some(x) => x,
            None => continue,
        };
        let vv: Value = serde_json::from_str(&vb).unwrap_or(Value::Null);
        let cid = vv
            .pointer("/data/cid")
            .and_then(|x| x.as_u64())
            .unwrap_or(0);
        let title = vv
            .pointer("/data/title")
            .and_then(|x| x.as_str())
            .unwrap_or("");
        if cid == 0 {
            continue;
        }
        let params = vec![
            ("bvid".to_string(), bvid.to_string()),
            ("cid".to_string(), cid.to_string()),
            ("fnval".to_string(), "4048".to_string()),
            ("fnver".to_string(), "0".to_string()),
            ("fourk".to_string(), "1".to_string()),
            ("qn".to_string(), "127".to_string()),
        ];
        let signed = match enc_wbi(&params, &keys.0, &keys.1, now_secs()) {
            Ok(s) => s,
            Err(_) => continue,
        };
        let url = format!(
            "https://api.bilibili.com/x/player/wbi/playurl?{}",
            signed.query()
        );
        let (_, pb) = match c.get(&url, &[]) {
            Some(x) => x,
            None => continue,
        };
        let pv: Value = serde_json::from_str(&pb).unwrap_or(Value::Null);
        let d = pv.get("data");
        let flac_id = d
            .and_then(|x| x.pointer("/dash/flac/audio/id"))
            .and_then(|x| x.as_u64());
        let dolby_n = d
            .and_then(|x| x.pointer("/dash/dolby/audio"))
            .and_then(|x| x.as_array())
            .map(|a| a.len())
            .unwrap_or(0);
        let dolby_id = d
            .and_then(|x| x.pointer("/dash/dolby/audio/0/id"))
            .and_then(|x| x.as_u64());
        println!("[{i}] {bvid} {title}");
        println!("    flac.audio.id={flac_id:?} dolby.audio条数={dolby_n} dolby_id={dolby_id:?}");
        if flac_id == Some(30251) || dolby_n > 0 {
            println!("    ★ 找到高音质源！flac={flac_id:?} dolby={dolby_id:?}");
            if let Some(a) = d.and_then(|x| x.pointer("/dash/flac/audio")) {
                println!(
                    "    flac codecs={:?} bw={:?}",
                    a.get("codecs"),
                    a.get("bandwidth")
                );
            }
            if let Some(arr) = d
                .and_then(|x| x.pointer("/dash/dolby/audio"))
                .and_then(|x| x.as_array())
            {
                for a in arr {
                    println!(
                        "    dolby codecs={:?} bw={:?}",
                        a.get("codecs"),
                        a.get("bandwidth")
                    );
                }
            }
            break;
        }
    }
}

/// corr：诊断 correspond 页面（cookie/info 时间戳 → RSA path → GET 页面，打印结构）。
fn cmd_corr(c: &mut Ctx) {
    let creds = match load_creds() {
        Some(x) => x,
        None => {
            eprintln!("无凭证");
            return;
        }
    };
    let cookies = creds["cookies"].as_object().cloned().unwrap_or_default();
    let get_ck = |k: &str| {
        cookies
            .get(k)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let bili_jct = get_ck("bili_jct");
    let ck = cookie_header(&creds);
    // 1. cookie/info
    let info_url =
        format!("https://passport.bilibili.com/x/passport-login/web/cookie/info?csrf={bili_jct}");
    let (_, ibody, _) = match raw_get(c, &info_url, Some(&ck)) {
        Some(x) => x,
        None => return,
    };
    let iv: Value = serde_json::from_str(&ibody).unwrap_or(Value::Null);
    println!(
        "cookie/info code={:?} refresh={:?} ts={:?}",
        iv.get("code"),
        iv.pointer("/data/refresh"),
        iv.pointer("/data/timestamp")
    );
    let ts = iv
        .pointer("/data/timestamp")
        .and_then(|x| x.as_i64())
        .unwrap_or(0);
    if ts <= 0 {
        eprintln!("无 timestamp");
        return;
    }
    // 2. correspond 页面
    let path = correspond_path(ts);
    let curl = format!("https://www.bilibili.com/correspond/1/{path}");
    match raw_get(c, &curl, Some(&ck)) {
        Some((status, html, _)) => {
            println!("correspond status={status} len={}", html.len());
            let marker = "id=\"1-name\"";
            match html.find(marker) {
                Some(pos) => {
                    let s = pos.saturating_sub(80);
                    let e = (pos + 200).min(html.len());
                    println!("找到 marker，片段: {:?}", &html[s..e]);
                }
                None => {
                    let head = &html[..html.len().min(600)];
                    println!("无 marker，页面头部: {:?}", head);
                }
            }
            if let Some(csrf) = extract_1name(&html) {
                println!("提取 refresh_csrf 成功: {}", mask(&csrf));
            }
        }
        None => {}
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut c = Ctx::new();
    let cmd = args.get(1).map(|s| s.as_str()).unwrap_or("help");
    match cmd {
        "nav" => cmd_nav(&mut c),
        "spi" => cmd_spi(&mut c),
        "ticket" => cmd_ticket(&mut c),
        "playurl" => {
            let bvid = args.get(2).map(|s| s.as_str()).unwrap_or("BV1xx411c7mD");
            let cid = args.get(3).map(|s| s.as_str()).unwrap_or("");
            let mode = args.get(4).map(|s| s.as_str()).unwrap_or("old");
            if cid.is_empty() {
                eprintln!("用法: probe playurl <bvid> <cid> <old|wbi-signed|wbi-unsigned>");
                return;
            }
            cmd_playurl(&mut c, bvid, cid, mode);
        }
        "view" => {
            let bvid = args.get(2).map(|s| s.as_str()).unwrap_or("BV1xx411c7mD");
            let mode = args.get(3).map(|s| s.as_str()).unwrap_or("old");
            cmd_view(&mut c, bvid, mode);
        }
        "hq" => cmd_hq(&mut c, args.get(2).map(|s| s.as_str())),
        "music" => cmd_music(&mut c),
        "scanmusic" => cmd_scanmusic(&mut c, args.get(2).map(|s| s.as_str()).unwrap_or("3")),
        "corr" => cmd_corr(&mut c),
        "pgc" => cmd_pgc(&mut c, args.get(2).map(|s| s.as_str()).unwrap_or("48831")),
        "login" => cmd_login(&mut c),
        "b2" => cmd_b2(&mut c),
        "b3" => cmd_b3(&mut c),
        "suite" => {
            let bvid = args.get(2).map(|s| s.as_str()).unwrap_or("BV1xx411c7mD");
            cmd_suite(&mut c, bvid);
        }
        "cdn" => {
            let url = args.get(2).map(|s| s.as_str()).unwrap_or("");
            let mirror = args.get(3).map(|s| s.as_str());
            if url.is_empty() {
                eprintln!("用法: probe cdn <url> [mirror_host]");
                return;
            }
            cmd_cdn(&mut c, url, mirror);
        }
        _ => {
            println!("bilidd M0 受控烟测（匿名 A 组，顺序低频，遇风控即停）");
            println!("  probe nav                          匿名 nav + WBI 密钥");
            println!("  probe spi                          finger/spi 取 buvid3/4");
            println!("  probe ticket                       GenWebTicket（匿名）");
            println!("  probe view <bvid> <old|wbi-signed|wbi-unsigned>");
            println!("  probe playurl <bvid> <cid> <old|wbi-signed|wbi-unsigned>");
            println!("  probe cdn <url> [mirror_host]      Range bytes=0-1023 探测");
        }
    }
    eprintln!("本轮请求数={} stopped={}", c.count, c.stopped);
}
