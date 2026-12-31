use super::driver;
use crate::r#impl::tex::TexrefLazyData;
use crate::r#impl::{driver::GlobalState, function::Function};
use crate::r#impl::{function, surf, tex, SendPtr};
use cuda_types::{cuda::*, dark_api::FatbinFileHeader};
use dark_api::FunctionArgInfo;
use hip_runtime_sys::*;
use rustc_hash::FxHashMap;
use std::collections::hash_map;
use std::ptr;
use std::sync::Mutex;
use std::{
    borrow::Cow,
    ffi::{CStr, CString},
    fs, mem,
    ops::ControlFlow,
};
use zluda_common::{CodeLibraryRef, CodeModuleRef, ZludaObject};

pub(crate) struct Module {
    pub(crate) base: hipModule_t,
    pub(crate) sm_version: u32,
    pub(crate) has_texref: bool,
    pub(crate) bit32: Option<Metadata32Bit>,
    pub(crate) mutable: Mutex<ModuleMutable>,
}

pub(crate) struct ModuleMutable {
    functions: FxHashMap<CString, Box<Function>>,
    pub(crate) surfrefs: FxHashMap<CString, Box<surf::SurfRefData>>,
    pub(crate) texrefs: FxHashMap<CString, Box<tex::TexrefLazyData>>,
    pub(crate) texref_stream: Option<hipStream_t>,
    pub(crate) texref_event: OwnedEvent,
}

impl ModuleMutable {
    pub(crate) fn get_function(
        &mut self,
        owner: Option<SendPtr<Module>>,
        module: hipModule_t,
        sm_version: u32,
        name: CString,
        explicit_args_size_align: Option<Vec<FunctionArgInfo>>,
    ) -> Result<&Function, CUerror> {
        Ok(match self.functions.entry(name) {
            hash_map::Entry::Occupied(entry) => &*entry.into_mut(),
            hash_map::Entry::Vacant(entry) => {
                let mut func_handle = unsafe { std::mem::zeroed() };
                unsafe { hipModuleGetFunction(&mut func_handle, module, entry.key().as_ptr()) }?;
                let func = Box::new(Function {
                    base: func_handle,
                    sm_version,
                    texrefs: owner,
                    explicit_args_size_align,
                });
                &*entry.insert(func)
            }
        })
    }
}

impl ZludaObject for Module {
    const COOKIE: usize = 0xe9138bd040487d4a;

    type Error = CUerror;
    type CudaHandle = CUmodule;

    fn drop_checked(&mut self) -> CUresult {
        unsafe { hipModuleUnload(self.base) }?;
        Ok(())
    }
}

struct OwnedEvent(hipEvent_t);

unsafe impl Send for OwnedEvent {}
unsafe impl Sync for OwnedEvent {}

impl Drop for OwnedEvent {
    fn drop(&mut self) {
        unsafe {
            if !self.0.is_null() {
                hipEventDestroy(self.0).ok();
            }
        }
    }
}

pub(crate) struct Metadata32Bit {
    pub globals: Vec<Global32Bit>,
    pub explicit_args_size_align: FxHashMap<String, Vec<FunctionArgInfo>>,
}

impl Metadata32Bit {
    fn new(meta: &kernel_metadata::ModuleMetadata32Bit) -> Self {
        let globals = meta
            .globals
            .iter()
            .map(|g| Global32Bit {
                name: CString::new(&*g.name).unwrap(),
                initializer: g.initializer.to_vec(),
                align: g.align,
            })
            .collect();
        let explicit_args_size_align = meta
            .explicit_args_size_align
            .iter()
            .map(|(key, value)| {
                let key = key.to_string();
                let value = value
                    .iter()
                    .map(|(size, align)| FunctionArgInfo {
                        size: *size,
                        align: *align,
                    })
                    .collect();
                (key, value)
            })
            .collect();
        Self {
            globals,
            explicit_args_size_align,
        }
    }

    fn from_archived(archived: &kernel_metadata::ArchivedModuleMetadata32Bit) -> Self {
        let globals = archived
            .globals
            .iter()
            .map(|g| Global32Bit {
                name: CString::new(g.name.as_str()).unwrap(),
                initializer: g.initializer.to_vec(),
                align: g.align.to_native(),
            })
            .collect();
        let explicit_args_size_align = archived
            .explicit_args_size_align
            .iter()
            .map(|kv| {
                (
                    kv.0.to_string(),
                    kv.1.iter()
                        .map(|x| FunctionArgInfo {
                            size: x.0.to_native(),
                            align: x.1.to_native(),
                        })
                        .collect(),
                )
            })
            .collect();
        Self {
            globals,
            explicit_args_size_align,
        }
    }
}

pub(crate) struct Global32Bit {
    pub name: CString,
    pub initializer: Vec<u8>,
    pub align: u32,
}

impl Module {
    pub(crate) fn new(
        base: hipModule_t,
        (sm_version, has_texref): (u32, bool),
        bit32: Option<Metadata32Bit>,
    ) -> Self {
        Self {
            base,
            sm_version,
            has_texref,
            mutable: Mutex::new(ModuleMutable {
                functions: FxHashMap::default(),
                surfrefs: FxHashMap::default(),
                texrefs: FxHashMap::default(),
                texref_stream: None,
                texref_event: OwnedEvent(ptr::null_mut()),
            }),
            bit32,
        }
    }

    pub(crate) fn get_function<'a>(&'a self, name: &CStr) -> Result<&'static Function, CUerror> {
        let mut mutable = self.mutable.lock().map_err(|_| CUerror::UNKNOWN)?;
        let explicit_args = self.bit32.as_ref().and_then(|meta| {
            meta.explicit_args_size_align
                .get(name.to_str().ok()?)
                .map(Vec::clone)
        });
        let owner = if self.has_texref {
            unsafe { SendPtr::new(self as *const _ as *mut _) }
        } else {
            None
        };
        mutable
            .get_function(
                owner,
                self.base,
                self.sm_version,
                name.to_owned(),
                explicit_args,
            )
            .map(|f| unsafe { (f as *const Function).as_ref().unwrap() })
    }

    pub(crate) fn flush_texrefs(&self, stream: hipStream_t) -> hipError_t {
        let mut updated_texobj = false;
        {
            let mut mutable_module = self.mutable.lock().map_err(|_| hipErrorCode_t::Unknown)?;
            if let Some(old_stream) = mutable_module.texref_stream {
                if old_stream.0 != stream.0 && !mutable_module.texref_event.0.is_null() {
                    unsafe { hipStreamWaitEvent(stream, mutable_module.texref_event.0, 0) }?;
                }
            }
            for (_, texref) in mutable_module.texrefs.iter_mut() {
                if texref.commit(stream)? {
                    updated_texobj = true;
                }
            }
            if updated_texobj {
                let mut event = ptr::null_mut();
                unsafe {
                    hipEventCreateWithFlags(
                        &mut event,
                        hipEventDisableTiming | hipEventDisableSystemFence,
                    )
                }?;
                unsafe { hipEventRecord(event, stream) }?;
                mutable_module.texref_event = OwnedEvent(event);
            }
            mutable_module.texref_stream = Some(stream);
        }
        Ok(())
    }
}

fn get_best_ptx_and_compile(
    global_state: &GlobalState,
    image: CodeLibraryRef<'_>,
) -> Result<(hipModule_t, (u32, bool), Option<Metadata32Bit>), CUerror> {
    let mut ptx_modules = Vec::new();
    unsafe {
        CodeLibraryRef::iterate_modules(image, |_, module| match module {
            Ok(CodeModuleRef::Text(ptx)) => {
                ptx_modules.push(Cow::Borrowed(ptx));
            }
            Ok(CodeModuleRef::File(file)) => {
                if file.header.kind != FatbinFileHeader::HEADER_KIND_PTX {
                    return;
                }
                if let Ok(text) = file.get_or_decompress_content(true) {
                    if let Some(text) = cow_bytes_to_str(text) {
                        ptx_modules.push(text);
                    }
                }
            }
            _ => {}
        })
    };
    let maybe_module = ptx_modules
        .iter()
        .rev() // TODO: actually sort by SM
        .try_fold(
            None,
            |acc: Option<(&Cow<'_, str>, ptx_parser::Module<'_>)>, src| {
                let maybe_ast = if cfg!(debug_assertions) {
                    ptx_parser::parse_module_checked(src)
                } else {
                    Ok(ptx_parser::parse_module_unchecked(src))
                };
                match maybe_ast {
                    Err(_) => ControlFlow::Continue(acc),
                    Ok(ast) => {
                        if ast.invalid_directives == 0 {
                            return ControlFlow::Break((src, ast));
                        } else {
                            ControlFlow::Continue(Some(match acc {
                                Some(best_known) => {
                                    if ast.invalid_directives < best_known.1.invalid_directives {
                                        (src, ast)
                                    } else {
                                        best_known
                                    }
                                }
                                None => (src, ast),
                            }))
                        }
                    }
                }
            },
        );
    let (text, module) = match maybe_module {
        ControlFlow::Break((ast, module)) | ControlFlow::Continue(Some((ast, module))) => {
            (Some(ast), module)
        }
        ControlFlow::Continue(None) => {
            if cfg!(debug_assertions) {
                return Err(CUerror::NO_BINARY_FOR_GPU);
            }
            (
                None,
                ptx_parser::Module {
                    ptx_version: (1, 0),
                    sm_version: 0,
                    directives: Vec::new(),
                    invalid_directives: usize::MAX,
                    address_size: 64,
                },
            )
        }
    };
    // TODO: get this information on initialization
    let hip_properties = get_hip_properties()?;
    let gcn_arch = get_gcn_arch(&hip_properties)?;
    let attributes = ExtraCacheAttributes {
        clock_rate: hip_properties.clockRate as u32,
        is_debug: cfg!(debug_assertions),
    };
    let mut cache_with_key = match (text, global_state.cache_path.as_ref()) {
        (Some(text), Some(p)) => (|| {
            let cache = zluda_cache::ModuleCache::open(p)?;
            let key = get_cache_key(gcn_arch, &text, &attributes)?;
            Some((cache, key))
        })(),
        _ => None,
    };
    let cached_binary = load_cached_binary(&mut cache_with_key);
    let (elf_module, (sm_version, has_texrefs), zluda32) = cached_binary
        .ok_or(CUerror::UNKNOWN)
        .or_else(|_| compile_and_cache(gcn_arch, attributes, module, &mut cache_with_key))?;
    let mut hip_module = unsafe { mem::zeroed() };
    unsafe { hipModuleLoadData(&mut hip_module, elf_module.as_ptr().cast()) }?;
    Ok((hip_module, (sm_version, has_texrefs), zluda32))
}

fn cow_bytes_to_str<'a>(data: Cow<'a, [u8]>) -> Option<Cow<'a, str>> {
    match data {
        Cow::Borrowed(bytes) => std::str::from_utf8(bytes).map(Cow::Borrowed).ok(),
        Cow::Owned(bytes) => String::from_utf8(bytes).map(Cow::Owned).ok(),
    }
}

pub(crate) fn load_hip_module(
    library: CodeLibraryRef,
) -> Result<(hipModule_t, (u32, bool), Option<Metadata32Bit>), CUerror> {
    let global_state = driver::global_state()?;
    get_best_ptx_and_compile(global_state, library)
}

#[derive(serde::Serialize)]
struct ExtraCacheAttributes {
    is_debug: bool,
    clock_rate: u32,
}

fn get_hip_properties<'a>() -> Result<hipDeviceProp_tR0600, CUerror> {
    let hip_dev = super::context::get_current_device()?;
    let mut props = unsafe { mem::zeroed() };
    unsafe { hipGetDevicePropertiesR0600(&mut props, hip_dev) }?;
    Ok(props)
}

fn get_gcn_arch<'a>(props: &'a hipDeviceProp_tR0600) -> Result<&'a str, CUerror> {
    let gcn_arch = unsafe { CStr::from_ptr(props.gcnArchName.as_ptr()) };
    gcn_arch.to_str().map_err(|_| CUerror::UNKNOWN)
}

fn get_cache_key<'a, 'b>(
    isa: &'a str,
    text: &str,
    attributes: &impl serde::Serialize,
) -> Option<zluda_cache::ModuleKey<'a>> {
    // Serialization here is deterministic. When marking a type with
    // #[derive(serde::Serialize)] the derived implementation will just write
    // fields in the order of their declaration. It's not explictly guaranteed
    // by serde, but it is the only sensible thing to do, so I feel safe
    // to rely on it
    let serialized_attributes = serde_json::to_string(attributes).ok()?;
    Some(zluda_cache::ModuleKey {
        hash: blake3::hash(text.as_bytes()).to_hex(),
        compiler_version: "builtin",
        zluda_version: env!("VERGEN_GIT_SHA"),
        device: isa,
        backend_key: serialized_attributes,
        last_access: zluda_cache::ModuleCache::time_now(),
    })
}

fn load_cached_binary(
    cache_with_key: &mut Option<(zluda_cache::ModuleCache, zluda_cache::ModuleKey)>,
) -> Option<(Vec<u8>, (u32, bool), Option<Metadata32Bit>)> {
    let binary = cache_with_key
        .as_mut()
        .and_then(|(c, key)| c.get_module_binary(key))?;
    let archived_metadata = kernel_metadata::ModuleMetadataV2::read_object(&binary)?;
    let metadata = (
        archived_metadata.sm_version.to_native(),
        archived_metadata.has_texrefs,
    );
    let zluda32 = kernel_metadata::ModuleMetadata32Bit::read_object(&binary)
        .map(Metadata32Bit::from_archived);
    Some((binary, metadata, zluda32))
}

fn compile_and_cache(
    gcn_arch: &str,
    attributes: ExtraCacheAttributes,
    ast: ptx_parser::Module,
    cache_with_key: &mut Option<(zluda_cache::ModuleCache, zluda_cache::ModuleKey)>,
) -> Result<(Vec<u8>, (u32, bool), Option<Metadata32Bit>), CUerror> {
    let llvm_module = ptx::to_llvm_module(
        ast,
        ptx::Attributes {
            clock_rate: attributes.clock_rate,
        },
        |_| {},
    )
    .map_err(|_| CUerror::UNKNOWN)?;
    let ptx_impl = llvm_module.linked_bitcode();
    let sm_version = llvm_module.metadata.sm_version;
    let has_texrefs = llvm_module.metadata.has_texrefs;
    let metadata32 = llvm_module.metadata32.as_ref().map(Metadata32Bit::new);
    let elf_module = llvm_zluda::compile(
        &llvm_module.context,
        gcn_arch,
        llvm_module.llvm_ir,
        ptx_impl,
        llvm_module.attributes_ir,
        llvm_module.metadata,
        llvm_module.metadata32,
        None,
    )
    .map_err(|_| CUerror::UNKNOWN)?;
    if let Some((cache, key)) = cache_with_key {
        key.last_access = zluda_cache::ModuleCache::time_now();
        cache.insert_module(key, &elf_module);
    }
    Ok((elf_module, (sm_version, has_texrefs), metadata32))
}

pub(crate) fn load(module: &mut CUmodule, fname: &CStr) -> CUresult {
    let mut image = fs::read(fname.to_str().map_err(|_| CUerror::INVALID_VALUE)?)
        .map_err(|_| CUerror::INVALID_VALUE)?;
    // Null-terminate the image, in case it's text
    image.push(0);
    let library = unsafe { CodeLibraryRef::try_load(image.as_ptr() as *const std::ffi::c_void) }
        .map_err(|_| CUerror::NO_BINARY_FOR_GPU)?;
    let (hip_module, sm_version, meta32) = load_hip_module(library)?;
    *module = Module::new(hip_module, sm_version, meta32).wrap();
    Ok(())
}

pub(crate) fn load_data(module: &mut CUmodule, image: &std::ffi::c_void) -> CUresult {
    let library =
        unsafe { CodeLibraryRef::try_load(image) }.map_err(|_| CUerror::NO_BINARY_FOR_GPU)?;
    let (hip_module, metadata, meta32) = load_hip_module(library)?;
    *module = Module::new(hip_module, metadata, meta32).wrap();
    Ok(())
}

pub(crate) fn load_data_ex(
    module: &mut CUmodule,
    image: &std::ffi::c_void,
    _num_options: ::std::os::raw::c_uint,
    _options: Option<&mut CUjit_option_enum>,
    _option_values: Option<&mut *mut ::core::ffi::c_void>,
) -> CUresult {
    load_data(module, image)
}

pub(crate) fn unload(hmod: CUmodule) -> CUresult {
    zluda_common::drop_checked::<Module>(hmod)
}

pub(crate) fn get_function(
    hfunc: &mut &function::Function,
    module: &Module,
    name: &CStr,
) -> CUresult {
    *hfunc = module.get_function(name)?;
    Ok(())
}

pub(crate) fn get_global_v2(
    dptr: *mut hipDeviceptr_t,
    bytes: *mut usize,
    hmod: &Module,
    name: *const ::core::ffi::c_char,
) -> hipError_t {
    unsafe { hipModuleGetGlobal(dptr, bytes, hmod.base, name) }
}

pub(crate) fn get_loading_mode(mode: &mut cuda_types::cuda::CUmoduleLoadingMode) -> CUresult {
    *mode = cuda_types::cuda::CUmoduleLoadingMode::CU_MODULE_LAZY_LOADING;
    Ok(())
}

pub(crate) fn load_fat_binary(module: &mut CUmodule, image: &std::ffi::c_void) -> CUresult {
    load_data(module, image)
}

pub(crate) unsafe fn get_tex_ref(
    result: *mut CUtexref,
    hmod: &Module,
    name: *const ::core::ffi::c_char,
) -> hipError_t {
    if name.is_null() {
        return Err(hipErrorCode_t::InvalidValue);
    }
    let Some(result) = result.as_mut() else {
        return Err(hipErrorCode_t::InvalidValue);
    };
    let texref = {
        let mut mutable = hmod.mutable.lock().map_err(|_| hipErrorCode_t::Unknown)?;
        let name = CStr::from_ptr(name);
        match mutable.texrefs.entry(name.to_owned()) {
            hash_map::Entry::Occupied(entry) => entry.get().as_ref() as *const TexrefLazyData,
            hash_map::Entry::Vacant(entry) => {
                let mut devptr = mem::zeroed();
                let mut bytes = mem::zeroed();
                hipModuleGetGlobal(&mut devptr, &mut bytes, hmod.base, entry.key().as_ptr())?;
                if devptr.0.is_null() || bytes != mem::size_of::<hipTextureObject_t>() {
                    return Err(hipErrorCode_t::InvalidValue);
                }
                entry
                    .insert(Box::new(TexrefLazyData::new(hmod, devptr)))
                    .as_ref() as *const TexrefLazyData
            }
        }
    };
    *result = texref.cast_mut().cast();
    Ok(())
}

pub(crate) unsafe fn get_surf_ref(
    surfref: &mut &surf::SurfRefData,
    hmod: &Module,
    name: *const ::core::ffi::c_char,
) -> hipError_t {
    if name.is_null() {
        return Err(hipErrorCode_t::InvalidValue);
    }
    let name = CStr::from_ptr(name).to_owned();
    let result: *const surf::SurfRefData = {
        let mut module_mutable = hmod.mutable.lock().map_err(|_| hipErrorCode_t::Unknown)?;
        match module_mutable.surfrefs.entry(name) {
            hash_map::Entry::Occupied(entry) => std::ptr::from_ref(entry.get().as_ref()),
            hash_map::Entry::Vacant(entry) => {
                let mut texref = std::ptr::null_mut();
                hipModuleGetTexRef(&mut texref, hmod.base, entry.key().as_ptr())?;
                let mut devptr = mem::zeroed();
                let mut bytes = mem::zeroed();
                hipModuleGetGlobal(&mut devptr, &mut bytes, hmod.base, entry.key().as_ptr())?;
                std::ptr::from_ref(entry.insert(Box::new(surf::SurfRefData {
                    base: texref,
                    devptr,
                })))
            }
        }
    };
    *surfref = &*result;
    Ok(())
}
