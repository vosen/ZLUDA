//! CUDA arrays, mipmapped arrays, texture objects and surface objects (CUDA Driver API reference, "Array
//! Management", "Mipmapped Array Management", "Texture Object Management", "Surface Object Management").
//!
//! The device side samples in software (ptx/lib/metal_impl/texture.inc): a texture, sampler or surface handle is
//! the device address of a 16-word descriptor (the layout is documented in zluda_metal/tests/ptxconf/ptxconf.py,
//! `object_words`). An array is device memory with its texels packed: level after level, each level layer after
//! layer, z, y, x (texel bytes = channels * channel bytes); its handle is the driver's description of that memory.
//! A texture over pitched linear memory records the row pitch in the high half of descriptor word 13.
use super::memory::End;
use super::*;

// CUarray_format
const FMT_U8: c_uint = 0x01;
const FMT_U16: c_uint = 0x02;
const FMT_U32: c_uint = 0x03;
const FMT_S8: c_uint = 0x08;
const FMT_S16: c_uint = 0x09;
const FMT_S32: c_uint = 0x0a;
const FMT_HALF: c_uint = 0x10;
const FMT_FLOAT: c_uint = 0x20;

// CUDA_ARRAY3D flags
const ARRAY3D_LAYERED: c_uint = 0x01;
const ARRAY3D_CUBEMAP: c_uint = 0x04;

const TX_MAGIC: u64 = 1415075924;
const SF_MAGIC: u64 = 1398035526;

/// The channel bytes of a CUarray_format, or None for a format the sampler does not read
fn format_bytes(f: c_uint) -> Option<usize> {
    Some(match f {
        FMT_U8 | FMT_S8 => 1,
        FMT_U16 | FMT_S16 | FMT_HALF => 2,
        FMT_U32 | FMT_S32 | FMT_FLOAT => 4,
        _ => return None,
    })
}

/// The sampler's texel type code (texture.inc txEbOf / convF)
fn format_code(f: c_uint) -> u64 {
    match f {
        FMT_U8 => 0,
        FMT_U16 => 1,
        FMT_U32 => 2,
        FMT_S32 => 3,
        FMT_HALF => 6,
        FMT_FLOAT => 7,
        FMT_S8 => 20,
        FMT_S16 => 21,
        _ => 7,
    }
}

/// The surface channel format code (texture.inc fmtConv): formatted stores convert to it
fn surface_format(f: c_uint) -> u64 {
    match f {
        FMT_U8 => 2,
        FMT_S8 => 3,
        FMT_U16 => 6,
        FMT_S16 => 7,
        FMT_HALF => 8,
        FMT_U32 => 9,
        FMT_S32 => 10,
        _ => 11,
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct CUDA_ARRAY_DESCRIPTOR {
    width: usize,
    height: usize,
    format: c_uint,
    num_channels: c_uint,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct CUDA_ARRAY3D_DESCRIPTOR {
    width: usize,
    height: usize,
    depth: usize,
    format: c_uint,
    num_channels: c_uint,
    flags: c_uint,
}

/// A CUDA array (or one level of a mipmapped array): `base` is the device address of its first texel
pub struct Array {
    base: u64,
    /// the allocation holding it (freed with it unless it is a level of a mipmapped array)
    owner: Option<u64>,
    desc: CUDA_ARRAY3D_DESCRIPTOR,
    /// layers (1 unless layered or a cubemap)
    layers: usize,
}

impl Array {
    fn texel_bytes(&self) -> usize {
        self.desc.num_channels as usize * format_bytes(self.desc.format).unwrap_or(4)
    }
    fn w(&self) -> usize {
        self.desc.width.max(1)
    }
    fn h(&self) -> usize {
        self.desc.height.max(1)
    }
    /// depth of one layer (a layered array's Depth is its layer count)
    fn d(&self) -> usize {
        if self.desc.flags & (ARRAY3D_LAYERED | ARRAY3D_CUBEMAP) != 0 {
            1
        } else {
            self.desc.depth.max(1)
        }
    }
    fn pitch(&self) -> usize {
        self.w() * self.texel_bytes()
    }
    /// The array's bytes: rows of `pitch()`, slices of `h()` rows, d() * layers slices
    fn bytes_level(&self, lv: usize) -> usize {
        let (w, h, d) = ((self.w() >> lv).max(1), (self.h() >> lv).max(1), (self.d() >> lv).max(1));
        w * h * d * self.layers * self.texel_bytes()
    }
}

pub struct MipmappedArray {
    base: u64,
    desc: CUDA_ARRAY3D_DESCRIPTOR,
    layers: usize,
    levels: usize,
    level_arrays: Vec<*mut Array>,
}
unsafe impl Send for MipmappedArray {}
unsafe impl Sync for MipmappedArray {}

static ARRAYS: Handles<Array> = Handles::new();
static MIPMAPS: Handles<MipmappedArray> = Handles::new();

fn layers_of(d: &CUDA_ARRAY3D_DESCRIPTOR) -> usize {
    let n = if d.flags & ARRAY3D_LAYERED != 0 { d.depth.max(1) } else { 1 };
    if d.flags & ARRAY3D_CUBEMAP != 0 {
        n.max(6)
    } else {
        n
    }
}

fn validate_desc(d: &CUDA_ARRAY3D_DESCRIPTOR) -> Result<(), CUresult> {
    if d.width == 0 || format_bytes(d.format).is_none() || !matches!(d.num_channels, 1 | 2 | 4) {
        return Err(CUDA_ERROR_INVALID_VALUE);
    }
    if d.height == 0 && d.depth != 0 && d.flags & ARRAY3D_LAYERED == 0 {
        return Err(CUDA_ERROR_INVALID_VALUE);
    }
    if d.flags & ARRAY3D_CUBEMAP != 0 && (d.width != d.height || (d.flags & ARRAY3D_LAYERED == 0 && d.depth != 6)) {
        return Err(CUDA_ERROR_INVALID_VALUE);
    }
    Ok(())
}

unsafe fn alloc_zeroed(n: usize) -> Result<u64, CUresult> {
    let mut p: CUdeviceptr = 0;
    let r = memory::cuMemAlloc_v2(&mut p, n.max(1));
    if r != CUDA_SUCCESS {
        return Err(r);
    }
    if let Some((h, _)) = backend::host_pointer(p) {
        ptr::write_bytes(h, 0, n.max(1));
    }
    Ok(p)
}

unsafe fn create_array(out: *mut *mut Array, d: CUDA_ARRAY3D_DESCRIPTOR) -> CUresult {
    tri!(context::current());
    if out.is_null() {
        return CUDA_ERROR_INVALID_VALUE;
    }
    tri!(validate_desc(&d));
    let mut a = Array { base: 0, owner: None, desc: d, layers: layers_of(&d) };
    let base = tri!(alloc_zeroed(a.bytes_level(0)));
    a.base = base;
    a.owner = Some(base);
    *out = ARRAYS.insert(Arc::new(a));
    CUDA_SUCCESS
}

#[no_mangle]
pub unsafe extern "system" fn cuArrayCreate_v2(out: *mut *mut Array, p: *const CUDA_ARRAY_DESCRIPTOR) -> CUresult {
    if p.is_null() {
        return CUDA_ERROR_INVALID_VALUE;
    }
    let p = &*p;
    create_array(out, CUDA_ARRAY3D_DESCRIPTOR {
        width: p.width,
        height: p.height,
        depth: 0,
        format: p.format,
        num_channels: p.num_channels,
        flags: 0,
    })
}

#[no_mangle]
pub unsafe extern "system" fn cuArray3DCreate_v2(out: *mut *mut Array, p: *const CUDA_ARRAY3D_DESCRIPTOR) -> CUresult {
    if p.is_null() {
        return CUDA_ERROR_INVALID_VALUE;
    }
    create_array(out, *p)
}

pub(crate) fn array(a: *const Array) -> Result<Arc<Array>, CUresult> {
    ARRAYS.get(a).ok_or(CUDA_ERROR_INVALID_HANDLE)
}

#[no_mangle]
pub unsafe extern "system" fn cuArrayDestroy(a: *mut Array) -> CUresult {
    let arr = tri!(array(a));
    let Some(owner) = arr.owner else {
        // a level of a mipmapped array goes with it
        return CUDA_ERROR_INVALID_HANDLE;
    };
    ARRAYS.remove(a);
    memory::cuMemFree_v2(owner)
}

#[no_mangle]
pub unsafe extern "system" fn cuArrayGetDescriptor_v2(out: *mut CUDA_ARRAY_DESCRIPTOR, a: *mut Array) -> CUresult {
    let arr = tri!(array(a));
    if out.is_null() {
        return CUDA_ERROR_INVALID_VALUE;
    }
    *out = CUDA_ARRAY_DESCRIPTOR {
        width: arr.desc.width,
        height: arr.desc.height,
        format: arr.desc.format,
        num_channels: arr.desc.num_channels,
    };
    CUDA_SUCCESS
}

#[no_mangle]
pub unsafe extern "system" fn cuArray3DGetDescriptor_v2(out: *mut CUDA_ARRAY3D_DESCRIPTOR, a: *mut Array) -> CUresult {
    let arr = tri!(array(a));
    if out.is_null() {
        return CUDA_ERROR_INVALID_VALUE;
    }
    *out = arr.desc;
    CUDA_SUCCESS
}

#[no_mangle]
pub unsafe extern "system" fn cuMipmappedArrayCreate(
    out: *mut *mut MipmappedArray,
    p: *const CUDA_ARRAY3D_DESCRIPTOR,
    levels: c_uint,
) -> CUresult {
    tri!(context::current());
    if out.is_null() || p.is_null() || levels == 0 {
        return CUDA_ERROR_INVALID_VALUE;
    }
    let d = *p;
    tri!(validate_desc(&d));
    let layers = layers_of(&d);
    let proto = Array { base: 0, owner: None, desc: d, layers };
    let max_levels = (usize::BITS - proto.w().max(proto.h()).max(proto.d()).leading_zeros()) as usize;
    let levels = (levels as usize).min(max_levels).min(16);
    let total: usize = (0..levels).map(|l| proto.bytes_level(l)).sum();
    let base = tri!(alloc_zeroed(total));
    let mut level_arrays = Vec::new();
    let mut off = 0;
    for l in 0..levels {
        let mut ld = d;
        ld.width = (d.width >> l).max(1);
        if d.height != 0 {
            ld.height = (d.height >> l).max(1);
        }
        if d.depth != 0 && d.flags & (ARRAY3D_LAYERED | ARRAY3D_CUBEMAP) == 0 {
            ld.depth = (d.depth >> l).max(1);
        }
        level_arrays.push(ARRAYS.insert(Arc::new(Array { base: base + off as u64, owner: None, desc: ld, layers })));
        off += proto.bytes_level(l);
    }
    *out = MIPMAPS.insert(Arc::new(MipmappedArray { base, desc: d, layers, levels, level_arrays }));
    CUDA_SUCCESS
}

#[no_mangle]
pub unsafe extern "system" fn cuMipmappedArrayGetLevel(
    out: *mut *mut Array,
    m: *mut MipmappedArray,
    level: c_uint,
) -> CUresult {
    let Some(mm) = MIPMAPS.get(m) else { return CUDA_ERROR_INVALID_HANDLE };
    if out.is_null() || level as usize >= mm.levels {
        return CUDA_ERROR_INVALID_VALUE;
    }
    *out = mm.level_arrays[level as usize];
    CUDA_SUCCESS
}

#[no_mangle]
pub unsafe extern "system" fn cuMipmappedArrayDestroy(m: *mut MipmappedArray) -> CUresult {
    let Some(mm) = MIPMAPS.remove(m) else { return CUDA_ERROR_INVALID_HANDLE };
    for a in &mm.level_arrays {
        ARRAYS.remove(*a);
    }
    memory::cuMemFree_v2(mm.base)
}

/// One side of a 2D / 3D copy that is an array: the device address of texel byte (x, y, z), the row pitch and
/// slice height
pub(crate) fn array_end(a: *mut c_void, x: usize, y: usize, z: usize) -> Result<(End, usize, usize), CUresult> {
    let arr = array(a as *const Array)?;
    let (pitch, h) = (arr.pitch(), arr.h());
    let off = (z * h + y) * pitch + x;
    if off > arr.bytes_level(0) {
        return Err(CUDA_ERROR_INVALID_VALUE);
    }
    Ok((End { addr: arr.base + off as u64, device: true }, pitch, h))
}

// ---------------------------------------------------------------------------
// cuMemcpy between arrays and linear memory
// ---------------------------------------------------------------------------
unsafe fn copy_array_linear(
    a: *mut Array,
    a_off: usize,
    other: End,
    n: usize,
    to_array: bool,
    stream: Option<*mut Stream>,
) -> CUresult {
    let (ae, _, _) = tri!(array_end(a as *mut c_void, a_off, 0, 0));
    let c = if to_array { memory::Copy3D::linear(ae, other, n) } else { memory::Copy3D::linear(other, ae, n) };
    memory::run_copy(c, stream)
}

#[no_mangle]
pub unsafe extern "system" fn cuMemcpyHtoA_v2(a: *mut Array, off: usize, src: *const c_void, n: usize) -> CUresult {
    copy_array_linear(a, off, End { addr: src as u64, device: false }, n, true, None)
}
#[no_mangle]
pub unsafe extern "system" fn cuMemcpyAtoH_v2(dst: *mut c_void, a: *mut Array, off: usize, n: usize) -> CUresult {
    copy_array_linear(a, off, End { addr: dst as u64, device: false }, n, false, None)
}
#[no_mangle]
pub unsafe extern "system" fn cuMemcpyHtoAAsync_v2(
    a: *mut Array,
    off: usize,
    src: *const c_void,
    n: usize,
    s: *mut Stream,
) -> CUresult {
    copy_array_linear(a, off, End { addr: src as u64, device: false }, n, true, Some(s))
}
#[no_mangle]
pub unsafe extern "system" fn cuMemcpyAtoHAsync_v2(
    dst: *mut c_void,
    a: *mut Array,
    off: usize,
    n: usize,
    s: *mut Stream,
) -> CUresult {
    copy_array_linear(a, off, End { addr: dst as u64, device: false }, n, false, Some(s))
}
#[no_mangle]
pub unsafe extern "system" fn cuMemcpyDtoA_v2(a: *mut Array, off: usize, src: CUdeviceptr, n: usize) -> CUresult {
    copy_array_linear(a, off, memory::unified(src), n, true, None)
}
#[no_mangle]
pub unsafe extern "system" fn cuMemcpyAtoD_v2(dst: CUdeviceptr, a: *mut Array, off: usize, n: usize) -> CUresult {
    copy_array_linear(a, off, memory::unified(dst), n, false, None)
}
#[no_mangle]
pub unsafe extern "system" fn cuMemcpyAtoA_v2(
    dst: *mut Array,
    doff: usize,
    src: *mut Array,
    soff: usize,
    n: usize,
) -> CUresult {
    let (se, _, _) = tri!(array_end(src as *mut c_void, soff, 0, 0));
    copy_array_linear(dst, doff, se, n, true, None)
}

// ---------------------------------------------------------------------------
// Texture and surface objects
// ---------------------------------------------------------------------------
const RES_ARRAY: c_uint = 0;
const RES_MIPMAPPED_ARRAY: c_uint = 1;
const RES_LINEAR: c_uint = 2;
const RES_PITCH2D: c_uint = 3;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CUDA_RESOURCE_DESC {
    res_type: c_uint,
    /// the union res: array {hArray}, mipmap {hMipmappedArray}, linear {devPtr, format, numChannels,
    /// sizeInBytes}, pitch2D {devPtr, format, numChannels, width, height, pitchInBytes}, reserved int[32]
    res: [u64; 16],
    flags: c_uint,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CUDA_TEXTURE_DESC {
    address_mode: [c_uint; 3],
    filter_mode: c_uint,
    flags: c_uint,
    max_anisotropy: c_uint,
    mipmap_filter_mode: c_uint,
    mipmap_level_bias: f32,
    min_mipmap_level_clamp: f32,
    max_mipmap_level_clamp: f32,
    border_color: [f32; 4],
    reserved: [c_int; 12],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CUDA_RESOURCE_VIEW_DESC {
    format: c_uint,
    width: usize,
    height: usize,
    depth: usize,
    first_mipmap_level: c_uint,
    last_mipmap_level: c_uint,
    first_layer: c_uint,
    last_layer: c_uint,
    reserved: [c_uint; 16],
}

const TRSF_READ_AS_INTEGER: c_uint = 0x01;
const TRSF_NORMALIZED_COORDINATES: c_uint = 0x02;

struct Object {
    res: CUDA_RESOURCE_DESC,
    tex: Option<CUDA_TEXTURE_DESC>,
    view: Option<CUDA_RESOURCE_VIEW_DESC>,
}

static OBJECTS: Mutex<Option<HashMap<u64, Object>>> = Mutex::new(None);

fn objects() -> std::sync::MutexGuard<'static, Option<HashMap<u64, Object>>> {
    OBJECTS.lock().unwrap_or_else(|e| e.into_inner())
}

/// CUaddress_mode (WRAP 0, CLAMP 1, MIRROR 2, BORDER 3) -> the sampler's code (wrap 0, clamp 1, border 2, mirror 3)
fn address_code(m: c_uint) -> u64 {
    match m {
        0 => 0,
        2 => 3,
        3 => 2,
        _ => 1,
    }
}

/// The resource's texels: (base, format, channels, w, h, d, layers, levels, flags word, cubemap)
struct Texels {
    base: u64,
    format: c_uint,
    channels: u64,
    dims: [u64; 3],
    layers: u64,
    levels: u64,
    pitch: u64,
    cubemap: bool,
}

unsafe fn texels(r: &CUDA_RESOURCE_DESC) -> Result<Texels, CUresult> {
    let from = |a: &Array, levels: usize| Texels {
        base: a.base,
        format: a.desc.format,
        channels: a.desc.num_channels as u64,
        dims: [a.desc.width as u64, a.desc.height as u64, if a.d() > 1 { a.d() as u64 } else { 0 }],
        layers: if a.desc.flags & (ARRAY3D_LAYERED | ARRAY3D_CUBEMAP) != 0 { a.layers as u64 } else { 0 },
        levels: levels as u64,
        pitch: 0,
        cubemap: a.desc.flags & ARRAY3D_CUBEMAP != 0,
    };
    match r.res_type {
        RES_ARRAY => Ok(from(&*array(r.res[0] as *const Array)?, 1)),
        RES_MIPMAPPED_ARRAY => {
            let mm = MIPMAPS.get(r.res[0] as *const MipmappedArray).ok_or(CUDA_ERROR_INVALID_HANDLE)?;
            let a = Array { base: mm.base, owner: None, desc: mm.desc, layers: mm.layers };
            Ok(from(&a, mm.levels))
        }
        RES_LINEAR | RES_PITCH2D => {
            let dev = r.res[0];
            let fc = r.res[1] as u32 as c_uint;
            let ch = (r.res[1] >> 32) as c_uint;
            let tb = format_bytes(fc).ok_or(CUDA_ERROR_INVALID_VALUE)? as u64 * ch as u64;
            if dev == 0 || !matches!(ch, 1 | 2 | 4) {
                return Err(CUDA_ERROR_INVALID_VALUE);
            }
            let (dims, pitch) = if r.res_type == RES_LINEAR {
                ([r.res[2] / tb, 0, 0], 0)
            } else {
                let (w, h, pitch) = (r.res[2], r.res[3], r.res[4]);
                if pitch < w * tb || w == 0 || h == 0 {
                    return Err(CUDA_ERROR_INVALID_VALUE);
                }
                ([w, h, 0], if pitch == w * tb { 0 } else { pitch })
            };
            Ok(Texels { base: dev, format: fc, channels: ch as u64, dims, layers: 0, levels: 1, pitch, cubemap: false })
        }
        _ => Err(CUDA_ERROR_INVALID_VALUE),
    }
}

/// Write a descriptor to new device memory; its address is the handle
unsafe fn publish(words: [u64; 16], o: Object) -> Result<u64, CUresult> {
    let p = alloc_zeroed(128)?;
    let Some((h, _)) = backend::host_pointer(p) else { return Err(CUDA_ERROR_OUT_OF_MEMORY) };
    ptr::copy_nonoverlapping(words.as_ptr() as *const u8, h, 128);
    objects().get_or_insert_with(HashMap::new).insert(p, o);
    Ok(p)
}

#[no_mangle]
pub unsafe extern "system" fn cuTexObjectCreate(
    out: *mut u64,
    res: *const CUDA_RESOURCE_DESC,
    tex: *const CUDA_TEXTURE_DESC,
    view: *const CUDA_RESOURCE_VIEW_DESC,
) -> CUresult {
    tri!(context::current());
    if out.is_null() || res.is_null() || tex.is_null() {
        return CUDA_ERROR_INVALID_VALUE;
    }
    let (r, t) = (*res, *tex);
    let x = tri!(texels(&r));
    let int_format = !matches!(x.format, FMT_HALF | FMT_FLOAT);
    let read_norm = int_format && t.flags & TRSF_READ_AS_INTEGER == 0;
    if t.filter_mode == 1 && int_format && !read_norm {
        // linear filtering needs a float result
        return CUDA_ERROR_INVALID_VALUE;
    }
    let flags = (if x.cubemap { 2 } else { 0 }) | (x.pitch << 32);
    let words = [
        TX_MAGIC,
        x.base,
        format_code(x.format),
        x.channels,
        (t.filter_mode == 1) as u64,
        address_code(t.address_mode[0]),
        (t.flags & TRSF_NORMALIZED_COORDINATES != 0) as u64,
        read_norm as u64,
        x.layers,
        x.dims[0],
        x.dims[1],
        x.dims[2],
        x.levels,
        flags,
        0,
        (t.mipmap_filter_mode == 1) as u64,
    ];
    let o = Object { res: r, tex: Some(t), view: (!view.is_null()).then(|| *view) };
    *out = tri!(publish(words, o));
    CUDA_SUCCESS
}

#[no_mangle]
pub unsafe extern "system" fn cuSurfObjectCreate(out: *mut u64, res: *const CUDA_RESOURCE_DESC) -> CUresult {
    tri!(context::current());
    if out.is_null() || res.is_null() {
        return CUDA_ERROR_INVALID_VALUE;
    }
    let r = *res;
    if r.res_type != RES_ARRAY {
        return CUDA_ERROR_INVALID_VALUE;
    }
    let a = tri!(array(r.res[0] as *const Array));
    let layered = a.desc.flags & (ARRAY3D_LAYERED | ARRAY3D_CUBEMAP) != 0;
    let words = [
        SF_MAGIC,
        a.base,
        a.texel_bytes() as u64,
        if layered { a.layers as u64 } else { 1 },
        a.w() as u64,
        a.h() as u64,
        a.d() as u64,
        surface_format(a.desc.format),
        a.desc.num_channels as u64,
        0,
        0,
        1,
        layered as u64,
        0,
        0,
        0,
    ];
    *out = tri!(publish(words, Object { res: r, tex: None, view: None }));
    CUDA_SUCCESS
}

unsafe fn destroy(h: u64, texture: bool) -> CUresult {
    let gone = {
        let mut o = objects();
        match o.as_mut().and_then(|m| m.get(&h)) {
            Some(obj) if obj.tex.is_some() == texture => o.as_mut().unwrap().remove(&h),
            _ => None,
        }
    };
    match gone {
        Some(_) => memory::cuMemFree_v2(h),
        None => CUDA_ERROR_INVALID_VALUE,
    }
}

#[no_mangle]
pub unsafe extern "system" fn cuTexObjectDestroy(h: u64) -> CUresult {
    destroy(h, true)
}
#[no_mangle]
pub unsafe extern "system" fn cuSurfObjectDestroy(h: u64) -> CUresult {
    destroy(h, false)
}

unsafe fn with_object<T>(h: u64, out: *mut T, f: impl FnOnce(&Object) -> Option<T>) -> CUresult {
    if out.is_null() {
        return CUDA_ERROR_INVALID_VALUE;
    }
    match objects().as_ref().and_then(|m| m.get(&h)).and_then(f) {
        Some(v) => {
            *out = v;
            CUDA_SUCCESS
        }
        None => CUDA_ERROR_INVALID_VALUE,
    }
}

#[no_mangle]
pub unsafe extern "system" fn cuTexObjectGetResourceDesc(out: *mut CUDA_RESOURCE_DESC, h: u64) -> CUresult {
    with_object(h, out, |o| o.tex.is_some().then_some(o.res))
}
#[no_mangle]
pub unsafe extern "system" fn cuSurfObjectGetResourceDesc(out: *mut CUDA_RESOURCE_DESC, h: u64) -> CUresult {
    with_object(h, out, |o| o.tex.is_none().then_some(o.res))
}
#[no_mangle]
pub unsafe extern "system" fn cuTexObjectGetTextureDesc(out: *mut CUDA_TEXTURE_DESC, h: u64) -> CUresult {
    with_object(h, out, |o| o.tex)
}
#[no_mangle]
pub unsafe extern "system" fn cuTexObjectGetResourceViewDesc(out: *mut CUDA_RESOURCE_VIEW_DESC, h: u64) -> CUresult {
    with_object(h, out, |o| o.view)
}
