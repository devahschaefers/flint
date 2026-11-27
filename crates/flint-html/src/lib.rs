//! Mail HTML rendering for the GPUI app, on Blitz (Stylo CSS, Taffy layout,
//! Parley text) painted to pixels with vello_cpu.
//!
//! The app shows the result as an image, so scrolling, clipping and every
//! overlay keep working as plain GPUI. A [`MailDocument`] stays alive after
//! painting so clicks can be hit-tested against the real layout.
//!
//! Safety: Blitz runs no scripts and fetches nothing on its own; every
//! resource request goes through [`MailNet`], which only answers `data:` URLs
//! unless remote images were allowed for this message, and counts what it
//! refused (tracking pixels, remote images, remote stylesheets and fonts).

pub mod audit;

use anyhow::Result;
use blitz_dom::{BaseDocument, DocumentConfig, UserAgentStylesheet};
use blitz_html::HtmlDocument;
use blitz_traits::net::{Bytes, NetHandler, NetProvider, Request};
use blitz_traits::shell::{ColorScheme, Viewport};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

/// The reading look for mail that brings no styles of its own. Colors stay
/// off elements that commonly sit on a sender's own (light) background.
pub const APP_STYLESHEET: &str = r#"
html, body { margin: 0; padding: 0; background: transparent; }
body {
  font-family: 'Helvetica Neue', Helvetica, Arial, sans-serif;
  font-size: 14px; line-height: 1.7; color: #cccccc;
  overflow-wrap: break-word;
}
p { margin: 0 0 10px; }
h1, h2 { margin: 14px 0 8px; font-size: 18px; font-weight: 600; }
h3 { margin: 12px 0 6px; font-size: 15px; font-weight: 600; }
ul, ol { margin: 0 0 10px; padding-left: 22px; }
blockquote { margin: 0 0 10px; border-left: 2px solid #6f9df0; padding-left: 12px; color: #888888; }
pre {
  margin: 0 0 10px; border: 1px solid #2a2a2a; border-radius: 8px; background: #151515;
  padding: 10px 12px; font-family: Menlo, monospace; font-size: 12.5px; white-space: pre-wrap;
}
code { font-family: Menlo, monospace; font-size: 12.5px; }
a, a[href] { color: #6f9df0; text-decoration: none; }
img { max-width: 100%; height: auto; }
table { max-width: 100%; }
"#;

/// The app's reading ground behind mail (sRGB), which a transparent body shows through
pub const APP_GROUND: [u8; 3] = [0x15, 0x15, 0x15];

/// Fetches a remote resource when remote content is allowed (http/https only)
pub type Fetcher = Arc<dyn Fn(&str) -> Option<Vec<u8>> + Send + Sync>;

pub struct RenderOptions {
    /// Layout width in CSS pixels (the message column)
    pub width: f32,
    /// Device pixels per CSS pixel (screen scale × interface zoom)
    pub scale: f32,
    /// Extra user-agent CSS (the app's look for unstyled mail)
    pub stylesheet: String,
    /// When set, remote images and stylesheets are fetched with it
    pub fetch: Option<Fetcher>,
    /// Lay out in the dark color scheme (`prefers-color-scheme: dark`)
    pub dark: bool,
}

pub struct Painted {
    /// Premultiplied RGBA, `pixel_width × pixel_height`
    pub rgba: Vec<u8>,
    pub pixel_width: u32,
    pub pixel_height: u32,
    /// Content height in CSS pixels
    pub height: f32,
    /// Painted width in CSS pixels: the column, or more for mail that overflows it
    pub content_width: f32,
    /// Remote resources refused (0 when remote content was allowed)
    pub blocked: usize,
}

/// Base URL of every message. Mail has no address of its own, and Blitz
/// panics resolving a relative URL against none, so relative URLs resolve
/// here instead and are never fetched (`.invalid` is reserved and never
/// resolves). Scheme-relative URLs (`//host/x.png`) become https, as in a
/// browser.
const BASE_URL: &str = "https://flint.invalid/";
const BASE_HOST: &str = "flint.invalid";

/// Answers `data:` URLs itself; everything else only through the fetcher
struct MailNet {
    fetch: Option<Fetcher>,
    blocked: AtomicUsize,
}

impl NetProvider for MailNet {
    fn fetch(&self, _doc_id: usize, request: Request, handler: Box<dyn NetHandler>) {
        let url = request.url.as_str().to_string();
        let bytes = match request.url.scheme() {
            "data" => decode_data_url(&url),
            "http" | "https" if request.url.host_str() == Some(BASE_HOST) => None,
            "http" | "https" => match &self.fetch {
                Some(fetch) => fetch(&url),
                None => {
                    self.blocked.fetch_add(1, Ordering::Relaxed);
                    None
                }
            },
            _ => None,
        };
        // Answer every request, refused or failed ones with nothing: Blitz
        // holds layout until each head stylesheet is answered
        handler.bytes(url, Bytes::from(bytes.unwrap_or_default()));
    }
}

/// `data:[<mime>][;base64],<payload>`
fn decode_data_url(url: &str) -> Option<Vec<u8>> {
    let rest = url.strip_prefix("data:")?;
    let (meta, payload) = rest.split_once(',')?;
    if meta.ends_with(";base64") {
        base64_decode(payload)
    } else {
        Some(percent_decode(payload))
    }
}

fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0;
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b' ' | b'\n' | b'\r' | b'\t' => continue,
            _ => return None,
        } as u32;
        buf = (buf << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
        }
    }
    Some(out)
}

/// Widest body painted, in CSS pixels, so a hostile width can't exhaust memory
const MAX_CONTENT_WIDTH: f32 = 4000.0;

/// A laid-out message body
pub struct MailDocument {
    doc: HtmlDocument,
    net: Arc<MailNet>,
    width: f32,
    scale: f32,
    dark: bool,
}

impl MailDocument {
    pub fn new(html: &str, opts: &RenderOptions) -> Result<MailDocument> {
        let net = Arc::new(MailNet { fetch: opts.fetch.clone(), blocked: AtomicUsize::new(0) });
        let viewport = viewport(opts.width, 1.0, opts.scale, opts.dark);
        let config = DocumentConfig {
            viewport: Some(viewport),
            ua_stylesheets: vec![
                UserAgentStylesheet::default_sheet(),
                UserAgentStylesheet::parse(&opts.stylesheet),
            ],
            net_provider: Some(net.clone() as Arc<dyn NetProvider>),
            base_url: Some(BASE_URL.to_string()),
            ..Default::default()
        };
        let mut doc = HtmlDocument::from_html(&as_html(html), config);
        let base: &mut BaseDocument = &mut doc;
        base.handle_messages();
        base.resolve(0.0);
        let mut this = MailDocument { doc, net, width: opts.width, scale: opts.scale, dark: opts.dark };
        // Lay out against the content height so nothing is clipped
        let h = this.height();
        this.set_viewport_height(h);
        Ok(this)
    }

    fn base(&mut self) -> &mut BaseDocument {
        &mut self.doc
    }

    fn set_viewport_height(&mut self, height: f32) {
        let vp = viewport(self.width, height.max(1.0), self.scale, self.dark);
        let base = self.base();
        base.set_viewport(vp);
        base.resolve(0.0);
    }

    /// Content height in CSS pixels: the document's scroll height. The root
    /// box alone isn't enough, since mail that sets `html, body { height:
    /// 100% }` sizes it to the (1px) first-pass viewport and overflows it.
    pub fn height(&self) -> f32 {
        let base: &BaseDocument = &self.doc;
        let root = base.root_element();
        let layout = root.final_layout();
        let box_bottom = layout.size.height + layout.margin.top + layout.margin.bottom;
        let overflow_bottom = layout.location.y + layout.scrollable_overflow_rect.bottom;
        box_bottom.max(overflow_bottom).max(1.0).ceil()
    }

    /// Width to paint in CSS pixels. Layout stays at the column width so mail
    /// that can reflow does; fixed-width mail that overflows gets the rest.
    pub fn content_width(&self) -> f32 {
        let base: &BaseDocument = &self.doc;
        let layout = base.root_element().final_layout();
        let right = layout.size.width.max(layout.scrollable_overflow_rect.right);
        if right <= self.width + 1.0 {
            self.width
        } else {
            right.ceil().min(MAX_CONTENT_WIDTH)
        }
    }

    /// Text and contrast checks against the ground the body is shown on
    pub fn audit(&self, ground: [u8; 3]) -> audit::Audit {
        audit::audit(&self.doc, ground)
    }

    pub fn blocked(&self) -> usize {
        self.net.blocked.load(Ordering::Relaxed)
    }

    pub fn paint(&mut self) -> Painted {
        let height = self.height();
        let content_width = self.content_width();
        let pw = (content_width * self.scale).ceil().max(1.0) as u32;
        let ph = (height * self.scale).ceil().max(1.0) as u32;
        let scale = self.scale as f64;
        let base = self.base();
        let rgba = anyrender::render_to_buffer::<anyrender_vello_cpu::VelloCpuImageRenderer, _>(
            |scene| blitz_paint::paint_scene(scene, base, scale, pw, ph, 0, 0),
            pw,
            ph,
        );
        Painted { rgba, pixel_width: pw, pixel_height: ph, height, content_width, blocked: self.blocked() }
    }

    /// The link under a point (CSS pixels from the body's top-left), if any
    pub fn link_at(&self, x: f32, y: f32) -> Option<String> {
        let base: &BaseDocument = &self.doc;
        let hit = base.hit(x, y)?;
        let mut node = base.get_node(hit.node_id);
        while let Some(n) = node {
            if let Some(el) = n.element_data() {
                if &*el.name.local == "a" {
                    if let Some(href) = el.attrs().iter().find(|a| &*a.name.local == "href") {
                        return Some(href.value.to_string());
                    }
                }
            }
            node = n.parent.and_then(|p| base.get_node(p));
        }
        None
    }
}

/// Mail is text/html, but `HtmlDocument::from_html` sniffs XHTML (an XML
/// declaration, an XHTML doctype line, or an XHTML namespace on a leading
/// `<html>`) and parses that as XML, where an unclosed `<img>` or `<br>`
/// swallows the rest of the mail. The sniff only looks at how the text
/// starts, so a leading empty comment sends everything through html5ever.
fn as_html(html: &str) -> String {
    let html = html.trim_start_matches('\u{feff}');
    let mut out = String::with_capacity(html.len() + 7);
    out.push_str("<!---->");
    out.push_str(html);
    out
}

fn viewport(width: f32, height: f32, scale: f32, dark: bool) -> Viewport {
    Viewport::new(
        (width * scale).ceil() as u32,
        (height * scale).ceil() as u32,
        scale,
        if dark { ColorScheme::Dark } else { ColorScheme::Light },
    )
}

// ---------- worker ----------

/// Documents are not `Send` (Blitz holds thread-local pieces), so they live
/// on one renderer thread. The UI asks it to render and hit-test by id and
/// drops documents it no longer shows.
#[derive(Clone)]
pub struct HtmlWorker {
    tx: std::sync::mpsc::Sender<Job>,
}

enum Job {
    Render { id: u64, html: String, opts: RenderOptions, reply: std::sync::mpsc::Sender<Result<Painted>> },
    LinkAt { id: u64, x: f32, y: f32, reply: std::sync::mpsc::Sender<Option<String>> },
    Drop { id: u64 },
}

fn panic_message(panic: &Box<dyn std::any::Any + Send>) -> String {
    panic
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown".into())
}

impl HtmlWorker {
    pub fn spawn() -> HtmlWorker {
        let (tx, rx) = std::sync::mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("mail-html".into())
            .spawn(move || {
                let mut docs: std::collections::HashMap<u64, MailDocument> = std::collections::HashMap::new();
                for job in rx {
                    match job {
                        Job::Render { id, html, opts, reply } => {
                            docs.remove(&id);
                            // A panic in Blitz costs this message, not the worker
                            let result = catch_unwind(AssertUnwindSafe(|| {
                                MailDocument::new(&html, &opts).map(|mut doc| (doc.paint(), doc))
                            }));
                            let result = match result {
                                Ok(Ok((painted, doc))) => {
                                    docs.insert(id, doc);
                                    Ok(painted)
                                }
                                Ok(Err(e)) => Err(e),
                                Err(panic) => Err(anyhow::anyhow!("renderer panicked: {}", panic_message(&panic))),
                            };
                            let _ = reply.send(result);
                        }
                        Job::LinkAt { id, x, y, reply } => {
                            let hit = catch_unwind(AssertUnwindSafe(|| docs.get(&id).and_then(|d| d.link_at(x, y))));
                            let _ = reply.send(hit.ok().flatten());
                        }
                        Job::Drop { id } => {
                            docs.remove(&id);
                        }
                    }
                }
            })
            .expect("spawn mail-html thread");
        HtmlWorker { tx }
    }

    /// Lay out and paint; blocks until done. Replaces any document under `id`.
    pub fn render(&self, id: u64, html: String, opts: RenderOptions) -> Result<Painted> {
        let (reply, rx) = std::sync::mpsc::channel();
        self.tx.send(Job::Render { id, html, opts, reply }).map_err(|_| anyhow::anyhow!("html worker gone"))?;
        rx.recv().map_err(|_| anyhow::anyhow!("html worker gone"))?
    }

    /// The link under a point of a rendered document (CSS pixels); blocks
    pub fn link_at(&self, id: u64, x: f32, y: f32) -> Option<String> {
        let (reply, rx) = std::sync::mpsc::channel();
        self.tx.send(Job::LinkAt { id, x, y, reply }).ok()?;
        rx.recv().ok().flatten()
    }

    pub fn drop_document(&self, id: u64) {
        let _ = self.tx.send(Job::Drop { id });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts() -> RenderOptions {
        RenderOptions { width: 400.0, scale: 1.0, stylesheet: String::new(), fetch: None, dark: true }
    }

    #[test]
    fn renders_and_hits_links() {
        let worker = HtmlWorker::spawn();
        let painted = worker
            .render(1, "<p style='margin:0'><a href='https://x.example/a' style='font-size:20px'>link</a></p><p>after</p>".into(), opts())
            .unwrap();
        assert!(painted.height > 20.0 && painted.pixel_width == 400);
        assert_eq!(worker.link_at(1, 10.0, 10.0).as_deref(), Some("https://x.example/a"));
        assert_eq!(worker.link_at(1, 300.0, 10.0), None);
        worker.drop_document(1);
        assert_eq!(worker.link_at(1, 10.0, 10.0), None);
    }

    #[test]
    fn blocks_remote_images_without_a_fetcher() {
        let worker = HtmlWorker::spawn();
        let painted = worker.render(2, "<img src='https://t.example/p.gif' width=1 height=1><p>hi</p>".into(), opts()).unwrap();
        assert_eq!(painted.blocked, 1);
    }

    #[test]
    fn paints_fixed_width_mail_past_the_column() {
        let worker = HtmlWorker::spawn();
        let html = "<body style='margin:0'><div style='width:1800px;height:20px;background:#ff0000'></div></body>";
        let painted = worker.render(3, html.into(), opts()).unwrap();
        assert_eq!(painted.content_width, 1800.0);
        assert_eq!(painted.pixel_width, 1800);
        assert_eq!(painted.rgba[1700 * 4], 255, "the part past the column is painted");
    }

    #[test]
    fn relative_urls_resolve_without_panicking_or_fetching() {
        let fetched = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let log = fetched.clone();
        let fetch: Fetcher = Arc::new(move |url: &str| {
            log.lock().unwrap().push(url.to_string());
            None
        });
        // Body stylesheets don't block rendering (head ones do; see below)
        let html = "<body style='background:url(img/bg.png)'><link rel=stylesheet href='/static/site.css'>\
            <link rel=stylesheet href='//fonts.example.com/css?family=X'><img src='logo.png'><p>hello</p></body>";
        let worker = HtmlWorker::spawn();
        let painted = worker.render(4, html.into(), RenderOptions { fetch: Some(fetch), ..opts() }).unwrap();
        assert!(painted.height > 10.0);
        // Only the scheme-relative URL leaves the message, as https
        let fetched = fetched.lock().unwrap().clone();
        assert_eq!(fetched, vec!["https://fonts.example.com/css?family=X".to_string()]);
        // and without a fetcher none of it is fetched
        let painted = worker.render(5, html.into(), opts()).unwrap();
        assert!(painted.height > 10.0);
    }

    #[test]
    fn refused_and_failed_head_stylesheets_do_not_block_layout() {
        let html = "<html><head><link rel=stylesheet href='https://fonts.example.com/css?family=X'></head>\
            <body><p>one</p><p>two</p><p>three</p></body></html>";
        let worker = HtmlWorker::spawn();
        // Refused: no fetcher
        let painted = worker.render(6, html.into(), opts()).unwrap();
        assert!(painted.height > 40.0, "laid out, not held at 1px: {}", painted.height);
        assert_eq!(painted.blocked, 1);
        // Failed: the fetcher gives up
        let fetch: Fetcher = Arc::new(|_| None);
        let painted = worker.render(7, html.into(), RenderOptions { fetch: Some(fetch), ..opts() }).unwrap();
        assert!(painted.height > 40.0, "laid out, not held at 1px: {}", painted.height);
    }

    #[test]
    fn xhtml_mail_parses_as_html() {
        // In XML the unclosed <img> would own the paragraph, hidden with it
        let body = "<body style='margin:0'><img src='https://t.example/p.gif' width='1' height='1' style='display:none'>\
            <p style='margin:0;height:30px'>visible</p></body></html>";
        let doctype = "<!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.0 Transitional//EN\" \"http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd\">\n";
        let worker = HtmlWorker::spawn();
        for (n, html) in [
            format!("{doctype}<html xmlns=\"http://www.w3.org/1999/xhtml\"><head></head>{body}"),
            format!("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<html><head></head>{body}"),
            format!("<html xmlns=\"http://www.w3.org/1999/xhtml\"><head></head>{body}"),
            format!("\u{feff}<html xmlns='http://www.w3.org/1999/xhtml'><head></head>{body}"),
        ]
        .into_iter()
        .enumerate()
        {
            let painted = worker.render(10 + n as u64, html, opts()).unwrap();
            assert!(painted.height >= 30.0, "case {n}: {}", painted.height);
        }
    }

    #[test]
    fn measures_content_past_a_full_height_body() {
        let html = "<html><head><style>html, body { height: 100%; margin: 0 }</style></head>\
            <body><div style='height:300px'>tall</div><p style='margin:0;height:50px'>after</p></body></html>";
        let worker = HtmlWorker::spawn();
        let painted = worker.render(20, html.into(), opts()).unwrap();
        assert_eq!(painted.height, 350.0);
    }

    #[test]
    fn data_urls() {
        assert_eq!(decode_data_url("data:text/plain;base64,aGk=").unwrap(), b"hi");
        assert_eq!(decode_data_url("data:,a%20b").unwrap(), b"a b");
    }
}

