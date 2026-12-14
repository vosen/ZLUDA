//! `ZLUDA_METAL_BACKEND=air`: run kernels on a real Apple GPU through the AIR execution service of the
//! development container (the `/air` file queue, driven by its `client.py`; `ZLUDA_AIR_CLIENT` names another
//! client, `ZLUDA_AIR_QUEUE` another queue).
//!
//! Device memory is host memory here (a device address is the host address of its bytes). A launch is one
//! `execute` request: the kernel's AIR (re-encoded for Metal's reader by the AIR writer, see compile.rs), the
//! allocations reachable from its parameters (each one a buffer, every 8-byte word of the parameters and of the
//! sent allocations that holds an address inside a sent allocation becomes an address patch, so the GPU sees its
//! own addresses), then every sent allocation is copied back. The service gives each request fresh memory, so
//! addresses never leak between launches; data does not survive on the GPU either, the host copy is the truth.
//!
//! Limits are the service's: 16 MiB of reachable data per launch, 1,048,576 threads per dispatch, 32 KiB of
//! threadgroup memory, 2 s per kernel (ZLUDA_AIR_GPU_TIMEOUT_MS, at most 20000).
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::sync::Mutex;

struct Block {
    size: u64,
    layout: std::alloc::Layout,
    /// memory the application owns (cuMemHostRegister): not freed by us
    registered: bool,
}

static MEM: Mutex<BTreeMap<u64, Block>> = Mutex::new(BTreeMap::new());

fn mem() -> std::sync::MutexGuard<'static, BTreeMap<u64, Block>> {
    MEM.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn alloc(size: u64) -> Result<u64, String> {
    let layout = std::alloc::Layout::from_size_align(((size.max(1) + 255) & !255) as usize, 256)
        .map_err(|e| e.to_string())?;
    let p = unsafe { std::alloc::alloc_zeroed(layout) };
    if p.is_null() {
        return Err("out of host memory".into());
    }
    mem().insert(p as u64, Block { size, layout, registered: false });
    Ok(p as u64)
}

pub fn free(addr: u64) -> bool {
    match mem().remove(&addr) {
        Some(b) => {
            if !b.registered {
                unsafe { std::alloc::dealloc(addr as *mut u8, b.layout) };
            }
            true
        }
        None => false,
    }
}

pub fn range(addr: u64) -> Option<(u64, u64)> {
    let m = mem();
    let (b, blk) = m.range(..=addr).next_back()?;
    (addr < b + blk.size.max(1)).then_some((*b, blk.size))
}

pub fn host_pointer(addr: u64) -> Option<(*mut u8, u64)> {
    range(addr).map(|(b, s)| (addr as *mut u8, b + s - addr))
}

pub fn register_host(p: *mut u8, len: u64) -> Result<u64, String> {
    let layout = std::alloc::Layout::from_size_align(1, 1).unwrap();
    mem().insert(p as u64, Block { size: len, layout, registered: true });
    Ok(p as u64)
}

pub fn unregister_host(addr: u64) -> bool {
    let mut m = mem();
    match m.get(&addr) {
        Some(b) if b.registered => {
            m.remove(&addr);
            true
        }
        _ => false,
    }
}

// ---------------------------------------------------------------------------------------------------------------
// base64 (RFC 4648)
const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn b64_encode(data: &[u8]) -> String {
    let mut s = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                s.push(B64[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

fn b64_decode(s: &str) -> Result<Vec<u8>, String> {
    let mut v = [255u8; 256];
    for (i, c) in B64.iter().enumerate() {
        v[*c as usize] = i as u8;
    }
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0);
    for c in s.bytes() {
        if c == b'=' || c.is_ascii_whitespace() {
            continue;
        }
        let d = v[c as usize];
        if d == 255 {
            return Err("bad base64 in the AIR service reply".into());
        }
        acc = acc << 6 | d as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------------------------
fn client() -> String {
    std::env::var("ZLUDA_AIR_CLIENT").unwrap_or_else(|_| "/air/client/client.py".into())
}

fn workdir() -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("zluda-air-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&d);
    d
}

/// Submit a request (JSON) with an optional AIR file; the reply's `result`. While the service refuses GPU work
/// (an earlier kernel of any client exceeded its time limit and may still run), wait for it, asking with
/// `capabilities` every 10 s for up to 3 minutes, then submit again: never a resubmission loop.
fn submit(job: &serde_json::Value, air: Option<&[u8]>) -> Result<serde_json::Value, String> {
    let mut r = submit_once(job, air);
    for _ in 0..2 {
        match &r {
            Err(e) if e.contains("Refusing GPU work") => {}
            _ => break,
        }
        let t0 = std::time::Instant::now();
        while t0.elapsed() < std::time::Duration::from_secs(180) {
            std::thread::sleep(std::time::Duration::from_secs(10));
            match submit_once(&serde_json::json!({"op": "capabilities"}), None) {
                // null (or false) once the timed-out kernel has ended
                Ok(c) if !c["gpu_busy_with_timed_out_kernel"].is_null()
                    && c["gpu_busy_with_timed_out_kernel"].as_bool() != Some(false) => continue,
                _ => break,
            }
        }
        r = submit_once(job, air);
    }
    r
}

fn submit_once(job: &serde_json::Value, air: Option<&[u8]>) -> Result<serde_json::Value, String> {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = workdir();
    let req = dir.join(format!("req{n}.json"));
    std::fs::File::create(&req)
        .and_then(|mut f| f.write_all(job.to_string().as_bytes()))
        .map_err(|e| format!("AIR request file: {e}"))?;
    let mut cmd = std::process::Command::new("python3");
    cmd.arg(client()).arg(&req);
    let airf = dir.join(format!("k{n}.air"));
    if let Some(a) = air {
        std::fs::write(&airf, a).map_err(|e| format!("AIR file: {e}"))?;
        cmd.arg("--air").arg(&airf);
    }
    if let Ok(q) = std::env::var("ZLUDA_AIR_QUEUE") {
        cmd.arg("--queue").arg(q);
    }
    let out = cmd.output().map_err(|e| format!("AIR client {}: {e}", client()))?;
    let _ = std::fs::remove_file(&req);
    let _ = std::fs::remove_file(&airf);
    let reply: serde_json::Value = serde_json::from_slice(&out.stdout)
        .map_err(|e| format!("AIR client reply ({e}): {}", String::from_utf8_lossy(&out.stderr).trim()))?;
    if reply["ok"].as_bool() != Some(true) {
        return Err(format!("AIR service: {}", reply["error"].as_str().unwrap_or("error")));
    }
    Ok(reply["result"].clone())
}

pub fn device_name() -> Result<String, String> {
    let r = submit(&serde_json::json!({"op": "capabilities"}), None)?;
    Ok(format!("{} (AIR service)", r["device"].as_str().unwrap_or("Apple GPU")))
}

pub struct Library {
    kernels: BTreeMap<String, (Vec<u8>, u64)>,
}

impl Library {
    pub fn new(kernels: &[crate::compile::Kernel]) -> Result<Self, String> {
        Ok(Library { kernels: kernels.iter().map(|k| (k.name.clone(), (k.air.clone(), k.static_shared))).collect() })
    }
    pub fn kernel(&self, name: &str) -> Result<Kernel, String> {
        let (air, ss) = self.kernels.get(name).ok_or_else(|| format!("no kernel {name}"))?;
        Ok(Kernel { name: name.to_string(), air: air.clone(), static_shared: *ss })
    }
}

pub struct Kernel {
    name: String,
    air: Vec<u8>,
    pub static_shared: u64,
}

/// Sent allocations: base -> (buffer index, size)
struct Sent {
    blocks: BTreeMap<u64, (usize, u64)>,
}

impl Sent {
    fn find(&self, v: u64) -> Option<(usize, u64)> {
        let (b, (i, s)) = self.blocks.range(..=v).next_back()?;
        (v < b + s.max(&1)).then_some((*i, v - b))
    }
}

/// Every 8-byte aligned word of `bytes` that is an address in a known allocation
fn addresses(bytes: &[u8]) -> impl Iterator<Item = (usize, u64)> + '_ {
    bytes.chunks_exact(8).enumerate().map(|(i, w)| (8 * i, u64::from_le_bytes(w.try_into().unwrap())))
}

impl Kernel {
    pub fn launch(&self, grid: [u32; 3], block: [u32; 3], params: &[u8], dynamic_shared: u32) -> Result<(), String> {
        let threads: u64 = (0..3).map(|i| grid[i] as u64 * block[i] as u64).product();
        if threads > 1 << 20 {
            return Err(format!("{threads} threads: the AIR service runs at most 1,048,576 per launch"));
        }
        // the allocations reachable from the parameters
        let mut reach = BTreeSet::new();
        let mut todo = vec![];
        let blocks: Vec<(u64, u64)> = mem().iter().map(|(b, k)| (*b, k.size)).collect();
        let owner = |v: u64| -> Option<u64> {
            let i = blocks.partition_point(|(b, _)| *b <= v);
            (i > 0 && v < blocks[i - 1].0 + blocks[i - 1].1.max(1)).then(|| blocks[i - 1].0)
        };
        let scan = |bytes: &[u8], reach: &mut BTreeSet<u64>, todo: &mut Vec<u64>| {
            for (_, v) in addresses(bytes) {
                if let Some(b) = owner(v) {
                    if reach.insert(b) {
                        todo.push(b);
                    }
                }
            }
        };
        scan(params, &mut reach, &mut todo);
        while let Some(b) = todo.pop() {
            let size = blocks.iter().find(|x| x.0 == b).unwrap().1;
            let bytes = unsafe { std::slice::from_raw_parts(b as *const u8, size as usize) };
            scan(bytes, &mut reach, &mut todo);
        }
        let total: u64 = reach.iter().map(|b| blocks.iter().find(|x| x.0 == *b).unwrap().1).sum();
        if total > 16 << 20 {
            return Err(format!("{total} bytes reachable from the parameters: the AIR service takes 16 MiB"));
        }
        let mut sent = Sent { blocks: BTreeMap::new() };
        let mut buffers = vec![];
        for (i, b) in reach.iter().enumerate() {
            let size = blocks.iter().find(|x| x.0 == *b).unwrap().1;
            sent.blocks.insert(*b, (i, size));
            let bytes = unsafe { std::slice::from_raw_parts(*b as *const u8, size as usize) };
            buffers.push(serde_json::json!({"size": size.max(16), "data": b64_encode(bytes)}));
        }
        let pi = buffers.len();
        let mut pbytes = params.to_vec();
        pbytes.resize(pbytes.len().max(16), 0);
        buffers.push(serde_json::json!({"size": pbytes.len(), "data": b64_encode(&pbytes)}));
        let mut patches = vec![];
        for (i, (b, (bi, size))) in sent.blocks.iter().enumerate() {
            debug_assert_eq!(i, *bi);
            let bytes = unsafe { std::slice::from_raw_parts(*b as *const u8, *size as usize) };
            for (off, v) in addresses(bytes) {
                if let Some((t, to)) = sent.find(v) {
                    patches.push(serde_json::json!({"buffer": bi, "offset": off, "target_buffer": t, "target_offset": to}));
                }
            }
        }
        for (off, v) in addresses(params) {
            if let Some((t, to)) = sent.find(v) {
                patches.push(serde_json::json!({"buffer": pi, "offset": off, "target_buffer": t, "target_offset": to}));
            }
        }
        if patches.len() > 4096 {
            return Err(format!("{} stored addresses: the AIR service patches at most 4096", patches.len()));
        }
        let mut cmd = serde_json::json!({
            "kernel": self.name,
            "bindings": [{"index": 0, "buffer": pi}],
            "grid": [grid[0] * block[0], grid[1] * block[1], grid[2] * block[2]],
            "group": block,
        });
        if dynamic_shared > 0 {
            cmd["threadgroup_memory"] = serde_json::json!([{"index": 0, "length": (dynamic_shared + 15) & !15}]);
        }
        let job = serde_json::json!({
            "op": "execute",
            "functionality": format!("ZLUDA (PTX -> AIR) kernel {}", self.name),
            "buffers": buffers,
            "address_patches": patches,
            "commands": [cmd],
            "readback": (0..pi).collect::<Vec<_>>(),
            "gpu_timeout_ms": std::env::var("ZLUDA_AIR_GPU_TIMEOUT_MS").ok().and_then(|v| v.parse::<u64>().ok()).unwrap_or(2000),
        });
        let r = submit(&job, Some(&self.air))?;
        if let Some(t) = r["dispatch_timings"].as_array().and_then(|a| a.first()) {
            if std::env::var_os("ZLUDA_AIR_TIMES").is_some() {
                eprintln!("zluda-air {} gpu {}", self.name, t);
            }
        }
        let bufs = r["buffers"].as_array().ok_or("AIR service: no buffers in the reply")?;
        for (k, (b, (bi, size))) in sent.blocks.iter().enumerate() {
            let rb = bufs.iter().find(|x| x["index"].as_u64() == Some(*bi as u64) || x["buffer"].as_u64() == Some(*bi as u64)).unwrap_or(&bufs[k]);
            let data = b64_decode(rb["data"].as_str().ok_or("AIR service: buffer without data")?)?;
            let n = (*size as usize).min(data.len());
            // the stored addresses were the GPU's: the host copy keeps its own
            let mut host = data[..n].to_vec();
            let orig = unsafe { std::slice::from_raw_parts(*b as *const u8, n) };
            for (off, v) in addresses(orig) {
                if sent.find(v).is_some() && off + 8 <= n {
                    host[off..off + 8].copy_from_slice(&orig[off..off + 8]);
                }
            }
            unsafe { std::ptr::copy_nonoverlapping(host.as_ptr(), *b as *mut u8, n) };
        }
        Ok(())
    }
}
