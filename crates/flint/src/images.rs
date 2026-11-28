//! Remote images in mail bodies, fetched off the render path.
//!
//! The renderer never waits on the network. A render answers each image from
//! this cache, or with nothing (the image takes its size from its attributes
//! and CSS), and records what it missed. Those URLs are then fetched here, a
//! few at a time over one keep-alive agent, and the body renders again as
//! they land. Bytes stay cached for the session, so a resize, a zoom, a
//! second look at the message (dark and paper) or another message from the
//! same sender costs no network.

use flint_html::Fetcher;
use futures::channel::mpsc::{unbounded, UnboundedReceiver, UnboundedSender};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Read;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Requests in flight at once
const PARALLEL: usize = 8;
/// One image's whole request
const TIMEOUT: Duration = Duration::from_secs(15);
/// Images larger than this are not worth a mail view
const MAX_IMAGE: u64 = 16 * 1024 * 1024;
/// Cached bytes kept before the oldest images are dropped
const MAX_CACHED: usize = 256 * 1024 * 1024;
/// A failed image is tried again by a render after this long (offline, a
/// server hiccup)
const RETRY_AFTER: Duration = Duration::from_secs(60);

enum Entry {
    Ready(Arc<Vec<u8>>),
    Failed(Instant),
    /// Being fetched; each waiter hears once when it lands
    Pending(Vec<UnboundedSender<()>>),
}

#[derive(Default)]
struct Cache {
    entries: HashMap<String, Entry>,
    /// Ready URLs, oldest first, for eviction
    order: VecDeque<String>,
    bytes: usize,
}

struct Images {
    cache: Mutex<Cache>,
    queue: Mutex<VecDeque<String>>,
    wake: Condvar,
}

fn images() -> &'static Images {
    static IMAGES: OnceLock<Images> = OnceLock::new();
    IMAGES.get_or_init(|| {
        let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(TIMEOUT)).build().into();
        for n in 0..PARALLEL {
            let agent = agent.clone();
            std::thread::Builder::new()
                .name(format!("mail-images-{n}"))
                .spawn(move || fetch_loop(agent))
                .expect("spawn mail image fetcher");
        }
        Images { cache: Mutex::default(), queue: Mutex::default(), wake: Condvar::new() }
    })
}

/// What a render fetches with: cached bytes, or nothing now (the URL is
/// added to `misses` for [`fetch`])
pub fn fetcher(misses: Arc<Mutex<HashSet<String>>>) -> Fetcher {
    Arc::new(move |url: &str| {
        let lower = url.to_ascii_lowercase();
        if !(lower.starts_with("https://") || lower.starts_with("http://")) {
            return None;
        }
        match images().cache.lock().unwrap().entries.get(url) {
            Some(Entry::Ready(bytes)) => return Some(bytes.as_ref().clone()),
            Some(Entry::Failed(at)) if at.elapsed() < RETRY_AFTER => return None,
            _ => {}
        }
        misses.lock().unwrap().insert(url.to_string());
        None
    })
}

/// Fetch `urls` (already being fetched ones are shared). The receiver hears
/// once per URL as each lands or fails; it closes after the last.
pub fn fetch(urls: impl IntoIterator<Item = String>) -> UnboundedReceiver<()> {
    let (tx, rx) = unbounded();
    let images = images();
    let mut queued = Vec::new();
    {
        let mut cache = images.cache.lock().unwrap();
        for url in urls {
            match cache.entries.get_mut(&url) {
                Some(Entry::Pending(waiters)) => waiters.push(tx.clone()),
                // Landed since the render asked; fresh failures stay failed
                Some(Entry::Ready(_)) => {
                    let _ = tx.unbounded_send(());
                }
                Some(Entry::Failed(at)) if at.elapsed() < RETRY_AFTER => {
                    let _ = tx.unbounded_send(());
                }
                _ => {
                    cache.entries.insert(url.clone(), Entry::Pending(vec![tx.clone()]));
                    queued.push(url);
                }
            }
        }
    }
    if !queued.is_empty() {
        images.queue.lock().unwrap().extend(queued);
        images.wake.notify_all();
    }
    rx
}

fn fetch_loop(agent: ureq::Agent) {
    let images = images();
    loop {
        let url = {
            let mut queue = images.queue.lock().unwrap();
            loop {
                if let Some(url) = queue.pop_front() {
                    break url;
                }
                queue = images.wake.wait(queue).unwrap();
            }
        };
        let bytes = get(&agent, &url);
        let mut cache = images.cache.lock().unwrap();
        let entry = match bytes {
            Some(bytes) => {
                cache.bytes += bytes.len();
                cache.order.push_back(url.clone());
                Entry::Ready(Arc::new(bytes))
            }
            None => Entry::Failed(Instant::now()),
        };
        if let Some(Entry::Pending(waiters)) = cache.entries.insert(url, entry) {
            for w in waiters {
                let _ = w.unbounded_send(());
            }
        }
        while cache.bytes > MAX_CACHED {
            let Some(old) = cache.order.pop_front() else { break };
            if let Some(Entry::Ready(bytes)) = cache.entries.remove(&old) {
                cache.bytes -= bytes.len();
            }
        }
    }
}

fn get(agent: &ureq::Agent, url: &str) -> Option<Vec<u8>> {
    let mut res = agent.get(url).call().ok()?;
    if !res.status().is_success() {
        return None;
    }
    let mut bytes = Vec::new();
    res.body_mut().as_reader().take(MAX_IMAGE).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}
