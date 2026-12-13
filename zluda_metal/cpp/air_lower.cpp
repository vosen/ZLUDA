// ZLUDA IR -> Metal AIR lowering.
//
// Input: the LLVM module produced by ZLUDA's PTX translator (ptx crate). That
// module uses the AMDGPU address space numbering (flat 0, global 1, shared 3,
// constant 4, private 5) and AMDGPU kernel calling convention, and calls the
// `__zluda_ptx_impl_*` helpers, which we link from zluda_ptx_metal_impl.bc.
//
// Output: one AIR module per kernel, i.e. LLVM bitcode following the Metal AIR
// conventions (air64 triple and data layout, AIR address spaces, kernel
// argument metadata in !air.kernel, air.* intrinsics). These modules are the
// `.air` files that metallib.cpp packs into a `.metallib` container.
//
// Everything here is implemented from the publicly observable AIR conventions
// (the shape of bitcode emitted for Metal Shading Language) and LLVM's own
// APIs; it does not use or link any Apple tool, header or library.

#include "air_lower.h"

#include <llvm/ADT/SmallVector.h>
#include <llvm/ADT/StringSwitch.h>
#include <llvm/Bitcode/BitcodeReader.h>
#include <llvm/Bitcode/BitcodeWriter.h>
#include <llvm/IR/Constants.h>
#include <llvm/IR/DataLayout.h>
#include <llvm/IR/DerivedTypes.h>
#include <llvm/IR/IRBuilder.h>
#include <llvm/IR/InstIterator.h>
#include <llvm/IR/Instructions.h>
#include <llvm/IR/IntrinsicInst.h>
#include <llvm/IR/Intrinsics.h>
#include <llvm/IR/LLVMContext.h>
#include <llvm/IR/Metadata.h>
#include <llvm/Analysis/ValueTracking.h>
#include <llvm/Support/KnownBits.h>
#include <llvm/IR/Module.h>
#include <llvm/IR/PassManager.h>
#include <llvm/IR/ReplaceConstant.h>
#include <llvm/IR/Verifier.h>
#include <llvm/Linker/Linker.h>
#include <llvm/Passes/PassBuilder.h>
#include <llvm/Support/MemoryBuffer.h>
#include <llvm/Support/raw_ostream.h>
#include <llvm/Support/Format.h>
#include <llvm/Transforms/IPO/AlwaysInliner.h>
#include <llvm/Transforms/IPO/GlobalDCE.h>
#include <llvm/Transforms/InstCombine/InstCombine.h>
#include <llvm/Transforms/Scalar/DCE.h>
#include <llvm/Transforms/Scalar/EarlyCSE.h>
#include <llvm/Transforms/Scalar/InferAddressSpaces.h>
#include <llvm/Transforms/Scalar/SROA.h>
#include <llvm/Transforms/Utils/Mem2Reg.h>
#include <llvm/Transforms/Scalar/SimplifyCFG.h>
#include <llvm/IR/LegacyPassManager.h>
#include <llvm/Transforms/Utils.h>
#include <llvm/Transforms/Utils/BasicBlockUtils.h>
#include <llvm/Transforms/Utils/Cloning.h>
#include <llvm/Transforms/Utils/Local.h>
#include <llvm/Transforms/Utils/LowerAtomic.h>
#include <llvm/Transforms/Utils/ValueMapper.h>

#include <chrono>
#include <cmath>
#include <cstring>
#include <functional>
#include <map>
#include <set>
#include <sstream>
#include <stdexcept>
#include <string>

using namespace llvm;

namespace
{

// ---------------------------------------------------------------------------
// Address spaces
// ---------------------------------------------------------------------------
namespace amd
{
constexpr unsigned Flat = 0, Global = 1, Shared = 3, Constant = 4, Private = 5, Constant32 = 6;
}
namespace air
{
constexpr unsigned Thread = 0, Device = 1, Constant = 2, Threadgroup = 3;
}

const char *AIR_TRIPLE = "air64-apple-macosx14.0.0";
const char *AIR_DATALAYOUT =
    "e-p:64:64:64-i1:8:8-i8:8:8-i16:16:16-i32:32:32-i64:64:64-f32:32:32-f64:64:64-"
    "v16:16:16-v24:32:32-v32:32:32-v48:64:64-v64:64:64-v96:128:128-v128:128:128-"
    "v192:256:256-v256:256:256-v512:512:512-v1024:1024:1024-n8:16:32";

struct LowerError : std::runtime_error
{
    using std::runtime_error::runtime_error;
};

[[noreturn]] void fail(const Twine &msg) { throw LowerError(msg.str()); }

std::string toString(const Value *v)
{
    std::string s;
    raw_string_ostream os(s);
    v->print(os);
    return s;
}

// Shared memory in device memory (ZludaAirInput.spill_shared, a kernel whose .shared exceeds the threadgroup
// memory): the bytes of dynamic shared memory of the launch, or UINT64_MAX (shared memory is threadgroup memory)
static uint64_t g_spillShared = UINT64_MAX;

unsigned mapAddressSpace(unsigned as)
{
    switch (as)
    {
    case amd::Private:
        return air::Thread;
    case amd::Flat: // generic pointers that survived inference: assume device memory
    case amd::Global:
        return air::Device;
    case amd::Constant:
    case amd::Constant32:
        return air::Constant;
    case amd::Shared:
        return g_spillShared != UINT64_MAX ? air::Device : air::Threadgroup;
    default:
        return air::Device;
    }
}

Type *mapType(Type *t)
{
    if (auto *pt = dyn_cast<PointerType>(t))
        return PointerType::get(t->getContext(), mapAddressSpace(pt->getAddressSpace()));
    if (auto *vt = dyn_cast<VectorType>(t))
    {
        Type *e = mapType(vt->getElementType());
        if (e != vt->getElementType())
            return VectorType::get(e, vt->getElementCount());
        return t;
    }
    if (auto *at = dyn_cast<ArrayType>(t))
    {
        Type *e = mapType(at->getElementType());
        if (e != at->getElementType())
            return ArrayType::get(e, at->getNumElements());
        return t;
    }
    if (auto *st = dyn_cast<StructType>(t))
    {
        bool changed = false;
        SmallVector<Type *, 8> elems;
        for (Type *e : st->elements())
        {
            Type *m = mapType(e);
            changed |= m != e;
            elems.push_back(m);
        }
        if (!changed)
            return t;
        if (!st->isLiteral())
            fail("named struct with pointer members is not supported: " + st->getName());
        return StructType::get(t->getContext(), elems, st->isPacked());
    }
    if (auto *ft = dyn_cast<FunctionType>(t))
    {
        SmallVector<Type *, 8> params;
        for (Type *p : ft->params())
            params.push_back(mapType(p));
        return FunctionType::get(mapType(ft->getReturnType()), params, ft->isVarArg());
    }
    return t;
}

// ZLUDA_COMPILE_TIMES: the time of each phase on stderr
static bool g_times = false;
static std::chrono::steady_clock::time_point g_t0;
static void lap(const char *what)
{
    if (g_times)
        errs() << "zluda-compile-time air:" << what << " "
               << format("%.2f", std::chrono::duration<double, std::milli>(std::chrono::steady_clock::now() - g_t0).count())
               << " ms\n";
}

// SIMD-group operations (ballot, shuffle, barriers) see which lanes execute them: like CUDA's clang, every function
// and call that may reach one is convergent, so that no pass merges the copies on the two sides of a divergent branch
// (activemask after `@p bra` gives each side's lanes) or moves them across control flow.
static void markConvergent(Module &m)
{
    auto simd = [](StringRef n) {
        return n.starts_with("air.simd") || n.starts_with("air.quad") || n.starts_with("air.wg.barrier") ||
               n.starts_with("air.simdgroup") || n.starts_with("llvm.amdgcn.") || n.starts_with("__zluda_metal_");
    };
    for (Function &f : m)
        if (!f.isDeclaration() || simd(f.getName()))
            f.addFnAttr(Attribute::Convergent);
    for (Function &f : m)
        for (Instruction &i : instructions(f))
            if (auto *cb = dyn_cast<CallBase>(&i))
                if (Function *callee = cb->getCalledFunction(); !callee || callee->isConvergent())
                    cb->addFnAttr(Attribute::Convergent);
}

// ---------------------------------------------------------------------------
// Pass pipeline helpers
// ---------------------------------------------------------------------------
// Inlining from the kernels down, simplifying between levels (ZLUDA_AIR_TOPDOWN_INLINE=0: off): AlwaysInliner works
// bottom-up, so the helper library's generic fallbacks (cvt.inc's xcvt, 3400 instructions) were first inlined into
// every cvt_* wrapper and those into every call site, then the constant control word folded all but one path away
// (27 conversions: ~110k instructions cloned, 63 of the module's 117 ms). Here a kernel's direct calls are inlined, the
// kernel is simplified (SROA, EarlyCSE, InstCombine, SimplifyCFG), and the calls that remain are inlined in the next
// round; dead helpers then go before the module's cleanup. Whatever is left after the rounds (recursion) goes to
// AlwaysInliner as before.
static void topDownInline(Module &m)
{
    const char *e = getenv("ZLUDA_AIR_TOPDOWN_INLINE");
    if (e && *e == '0')
        return;
    LoopAnalysisManager lam;
    FunctionAnalysisManager fam;
    CGSCCAnalysisManager cgam;
    ModuleAnalysisManager mam;
    PassBuilder pb;
    pb.registerModuleAnalyses(mam);
    pb.registerCGSCCAnalyses(cgam);
    pb.registerFunctionAnalyses(fam);
    pb.registerLoopAnalyses(lam);
    pb.crossRegisterProxies(lam, fam, cgam, mam);
    FunctionPassManager fpm;
    fpm.addPass(SROAPass(SROAOptions::ModifyCFG));
    fpm.addPass(EarlyCSEPass());
    fpm.addPass(InstCombinePass());
    fpm.addPass(SimplifyCFGPass());
    std::vector<Function *> kernels;
    for (Function &f : m)
        if (!f.isDeclaration() && f.getCallingConv() == CallingConv::AMDGPU_KERNEL)
            kernels.push_back(&f);
    for (Function *k : kernels)
        for (int round = 0; round < 16; round++)
        {
            std::vector<CallBase *> calls;
            for (Instruction &i : instructions(*k))
                if (auto *cb = dyn_cast<CallBase>(&i))
                    if (Function *callee = cb->getCalledFunction();
                        callee && callee != k && !callee->isDeclaration() && callee->hasFnAttribute(Attribute::AlwaysInline))
                        calls.push_back(cb);
            if (calls.empty())
                break;
            bool any = false;
            for (CallBase *cb : calls)
            {
                InlineFunctionInfo ifi;
                any |= InlineFunction(*cb, ifi).isSuccess();
            }
            if (!any)
                break;
            fam.invalidate(*k, PreservedAnalyses::none());
            fpm.run(*k, fam);
        }
    GlobalDCEPass().run(m, mam);
}

void runCleanup(Module &m, bool inlineAll, bool inferAddressSpaces)
{
    if (inlineAll)
        topDownInline(m);
    LoopAnalysisManager lam;
    FunctionAnalysisManager fam;
    CGSCCAnalysisManager cgam;
    ModuleAnalysisManager mam;
    PassBuilder pb;
    pb.registerModuleAnalyses(mam);
    pb.registerCGSCCAnalyses(cgam);
    pb.registerFunctionAnalyses(fam);
    pb.registerLoopAnalyses(lam);
    pb.crossRegisterProxies(lam, fam, cgam, mam);
    ModulePassManager mpm;
    if (inlineAll)
        mpm.addPass(AlwaysInlinerPass());
    FunctionPassManager fpm;
    fpm.addPass(SROAPass(SROAOptions::ModifyCFG));
    fpm.addPass(EarlyCSEPass());
    fpm.addPass(InstCombinePass());
    fpm.addPass(SimplifyCFGPass());
    if (inferAddressSpaces)
    {
        fpm.addPass(InferAddressSpacesPass(amd::Flat));
        fpm.addPass(InstCombinePass());
    }
    fpm.addPass(DCEPass());
    mpm.addPass(createModuleToFunctionPassAdaptor(std::move(fpm)));
    mpm.addPass(GlobalDCEPass());
    mpm.run(m, mam);
}

// ---------------------------------------------------------------------------
// Integer pointer arithmetic -> GEPs
//
// PTX does pointer arithmetic on integers (cvta, add.s64, ...). The translator
// faithfully emits ptrtoint/add/inttoptr. Metal cannot turn an integer into a
// threadgroup or thread pointer, so we recover the pointer provenance: any
// integer that is (ptrtoint P) + offsets, possibly through phi/select, is
// rewritten as a GEP chain on P.
// ---------------------------------------------------------------------------
// Thread-block clusters (.reqnctapercluster, function attribute "zluda-cluster-dims" of the translator): a cluster of
// C CTAs runs as one AGX threadgroup ("agx-cluster-dims", llvm/docs/AGXUsage.rst: the launch divides the grid by the
// cluster dims and multiplies the threadgroup's z by C). The special registers of the helper library derive from
// the placeholders __zluda_metal_cluster_dim(d) / __zluda_metal_explicit_cluster(), resolved here per kernel; each CTA
// gets its own copy of the kernel's .shared variables: they are laid out in one block of `stride` bytes, repeated C
// times (__zluda_cta_shared), and CTA `rank` uses the copy at rank * stride (rank = tid.z / (ntid.z / C), the
// threadgroup's z). mapa / getctarank use __zluda_metal_cluster_base() / __zluda_metal_cluster_stride(). Variables of
// the helper library named __zluda_cluster_* stay shared by the cluster.
static void clusterDimsOf(Function &f, unsigned d[3], bool *expl)
{
    d[0] = d[1] = d[2] = 1;
    *expl = f.hasFnAttribute("zluda-explicit-cluster");
    Attribute a = f.getFnAttribute("zluda-cluster-dims");
    if (!a.isValid())
        return;
    SmallVector<StringRef, 3> parts;
    a.getValueAsString().split(parts, ',');
    for (unsigned i = 0; i < 3 && i < parts.size(); i++)
        parts[i].trim().getAsInteger(10, d[i]);
    *expl = true;
}

// the PTX program's own .shared variables (the others are the helper library's)
static std::set<std::string> g_ptxShared;

static void resolveCluster(Module &m)
{
    LLVMContext &c = m.getContext();
    Type *i32 = Type::getInt32Ty(c);
    // the cluster of each function (after inlining, the kernels)
    auto dimsOf = [&](Function *f, unsigned d[3], bool *e) { clusterDimsOf(*f, d, e); };
    // per-CTA .shared variables of the kernels with clusters of more than one CTA
    std::vector<GlobalVariable *> vars;
    unsigned cd[3] = {1, 1, 1};
    bool expl = false;
    Function *kernel = nullptr;
    for (Function &f : m)
        if (!f.isDeclaration() && f.hasFnAttribute("zluda-cluster-dims"))
        {
            unsigned d[3];
            bool e;
            dimsOf(&f, d, &e);
            if (d[0] * d[1] * d[2] > 1 && !kernel)
            {
                kernel = &f;
                cd[0] = d[0], cd[1] = d[1], cd[2] = d[2];
                expl = e;
            }
        }
    unsigned C = cd[0] * cd[1] * cd[2];
    GlobalVariable *block = nullptr;
    uint64_t stride = 0;
    if (kernel)
    {
        const DataLayout &dl = m.getDataLayout();
        for (GlobalVariable &gv : m.globals())
        {
            if (gv.getAddressSpace() != amd::Shared || gv.getName().contains("__zluda_cluster_") || gv.use_empty())
                continue;
            if (auto *at = dyn_cast<ArrayType>(gv.getValueType()); at && at->getNumElements() == 0)
                continue; // dynamic shared memory: not per CTA (not supported with clusters)
            vars.push_back(&gv);
        }
        uint64_t off = 0, maxAlign = 16;
        std::vector<uint64_t> offs;
        for (GlobalVariable *gv : vars)
        {
            uint64_t al = std::max<uint64_t>(gv->getAlign() ? gv->getAlign()->value() : 1,
                                             dl.getABITypeAlign(gv->getValueType()).value());
            maxAlign = std::max(maxAlign, al);
            off = alignTo(off, al);
            offs.push_back(off);
            off += dl.getTypeAllocSize(gv->getValueType());
        }
        stride = alignTo(std::max<uint64_t>(off, 1), maxAlign);
        ArrayType *bt = ArrayType::get(Type::getInt8Ty(c), stride * C);
        block = new GlobalVariable(m, bt, false, GlobalValue::InternalLinkage, UndefValue::get(bt), "__zluda_cta_shared",
                                   nullptr, GlobalValue::NotThreadLocal, amd::Shared);
        block->setAlignment(Align(maxAlign));
        block->setMetadata("zluda.cluster", MDNode::get(c, {ConstantAsMetadata::get(ConstantInt::get(i32, stride)),
                                                           ConstantAsMetadata::get(ConstantInt::get(i32, C))}));
        // the helper library's per-CTA variables in each copy (offset, bytes): zeroed at kernel entry
        SmallVector<Metadata *, 8> helper;
        for (size_t k = 0; k < vars.size(); k++)
            if (!g_ptxShared.count(vars[k]->getName().str()))
            {
                helper.push_back(ConstantAsMetadata::get(ConstantInt::get(Type::getInt64Ty(c), offs[k])));
                helper.push_back(ConstantAsMetadata::get(
                    ConstantInt::get(Type::getInt64Ty(c), dl.getTypeAllocSize(vars[k]->getValueType()))));
            }
        if (!helper.empty())
            block->setMetadata("zluda.helper", MDNode::get(c, helper));
        FunctionCallee tpos = m.getOrInsertFunction("__zluda_metal_thread_position_in_threadgroup", i32, i32);
        FunctionCallee tptg = m.getOrInsertFunction("__zluda_metal_threads_per_threadgroup", i32, i32);
        std::map<Function *, Value *> rankOf;
        auto rank = [&](Function *f) -> Value * {
            auto it = rankOf.find(f);
            if (it != rankOf.end())
                return it->second;
            IRBuilder<> b(&*f->getEntryBlock().getFirstInsertionPt());
            Value *tz = b.CreateCall(tpos, {b.getInt32(2)});
            Value *nz = b.CreateUDiv(b.CreateCall(tptg, {b.getInt32(2)}), b.getInt32(C));
            Value *r = b.CreateUDiv(tz, nz, "cta.rank");
            rankOf[f] = r;
            return r;
        };
        for (size_t k = 0; k < vars.size(); k++)
        {
            GlobalVariable *gv = vars[k];
            convertUsersOfConstantsToInstructions({gv});
            std::vector<Use *> uses;
            for (Use &u : gv->uses())
                uses.push_back(&u);
            for (Use *u : uses)
            {
                auto *i = dyn_cast<Instruction>(u->getUser());
                if (!i)
                    continue;
                Function *f = i->getFunction();
                Value *r = rank(f);
                IRBuilder<> b(cast<Instruction>(r)->getNextNode());
                Value *o = b.CreateAdd(b.CreateMul(b.CreateZExt(r, b.getInt64Ty()), b.getInt64(stride)), b.getInt64(offs[k]));
                Value *p = b.CreateGEP(b.getInt8Ty(), block, o);
                if (p->getType() != gv->getType())
                    p = b.CreateAddrSpaceCast(p, gv->getType());
                u->set(p);
            }
        }
        for (GlobalVariable *gv : vars)
            if (gv->use_empty())
                gv->eraseFromParent();
    }
    // placeholders
    for (const char *name : {"__zluda_metal_cluster_dim", "__zluda_metal_explicit_cluster", "__zluda_metal_cluster_stride",
                             "__zluda_metal_cluster_base"})
    {
        Function *ph = m.getFunction(name);
        if (!ph)
            continue;
        std::vector<CallInst *> calls;
        for (User *u : ph->users())
            if (auto *ci = dyn_cast<CallInst>(u))
                calls.push_back(ci);
        for (CallInst *ci : calls)
        {
            unsigned d[3];
            bool e;
            dimsOf(ci->getFunction(), d, &e);
            bool mine = ci->getFunction() == kernel;
            Value *v;
            std::string n = name;
            if (n == "__zluda_metal_cluster_dim")
            {
                auto *k = dyn_cast<ConstantInt>(ci->getArgOperand(0));
                unsigned dim = k ? (unsigned)k->getZExtValue() : 0;
                v = ConstantInt::get(ci->getType(), dim < 3 ? d[dim] : 1);
            }
            else if (n == "__zluda_metal_explicit_cluster")
                v = ConstantInt::get(ci->getType(), e ? 1 : 0);
            else if (n == "__zluda_metal_cluster_stride")
                v = ConstantInt::get(ci->getType(), mine ? stride : 0);
            else
                v = mine && block ? (Value *)ConstantExpr::getPointerCast(block, ci->getType())
                                  : (Value *)Constant::getNullValue(ci->getType());
            ci->replaceAllUsesWith(v);
            ci->eraseFromParent();
        }
    }
    if (kernel)
    {
        std::string v = std::to_string(cd[0]) + "," + std::to_string(cd[1]) + "," + std::to_string(cd[2]);
        kernel->addFnAttr("zluda-cluster-dims-agx", v);
    }
    (void)expl;
}

// NaN constants: PTX arithmetic producing a NaN gives the canonical NaN (all ones but the sign: 0x7fffffff for .f32),
// which the AGX hardware produces at run time (+canonical-nan); LLVM's constant folding of f32 gives its default quiet NaN
// (0x7fc00000) instead. NaN constants of the program (bit patterns of the PTX source, the helper library) are hidden
// behind opaque calls during the cleanups; afterwards every default NaN constant comes from folding and is replaced by
// the canonical NaN, and the program's constants are restored. (f64 keeps NaN payloads in PTX, as LLVM's folding does.)
// floating point mode fast (ZLUDA_FP_MODE, compile.rs FpMode): the hardware's operations, within a few ulp
static bool g_fp_fast = false;
// and binary32 denormals flushed (ZLUDA_FP_MODE=fast-ftz)
static bool g_fp_ftz = false;

// .ftz identities: in a region that flushes binary32 subnormals (the function's denormal-fp-math-f32 entry mode,
// then ZLUDA's llvm.amdgcn.s.setreg writes of the denormal field), x * 1.0, x / 1.0, x + -0.0 and x - +0.0 flush x,
// which PTX code uses as an idiom; LLVM's simplification (InstCombine) takes them for x, its IR treating flushing as
// optional. Before it runs they become an explicit flush of x (x * -1.0 of -x), integer operations it keeps.
static void explicitFtzIdentities(Module &m)
{
    for (Function &f : m)
    {
        if (f.isDeclaration())
            continue;
        bool entryIeee = true;
        if (Attribute a = f.getFnAttribute("denormal-fp-math-f32"); a.isValid())
            entryIeee = a.getValueAsString().starts_with("ieee");
        bool anySetreg = false;
        for (Instruction &i : instructions(f))
            if (auto *ci = dyn_cast<CallInst>(&i); ci && ci->getCalledFunction() &&
                                                   ci->getCalledFunction()->getName() == "llvm.amdgcn.s.setreg")
                anySetreg = true;
        // a function switching modes: LLVM folds constants by one mode for the function, so until each operation
        // has its own (resolveFPModes, which restores the entry mode) it folds no subnormal ones
        if (anySetreg)
        {
            Attribute a = f.getFnAttribute("denormal-fp-math-f32");
            f.addFnAttr("zluda-denormal-entry-f32", a.isValid() ? a.getValueAsString() : "ieee,ieee");
            f.addFnAttr("denormal-fp-math-f32", "dynamic,dynamic");
        }
        if (entryIeee && !anySetreg && !g_fp_ftz)
            continue;
        // the registers' constants: SSA values
        {
            FunctionAnalysisManager fam;
            PassBuilder pb;
            pb.registerFunctionAnalyses(fam);
            PromotePass().run(f, fam);
        }
        std::map<BasicBlock *, bool> in;
        std::vector<BasicBlock *> work{&f.getEntryBlock()};
        in[&f.getEntryBlock()] = entryIeee;
        std::set<BasicBlock *> done;
        // (the operation, its x or -x, and whether a zero result is +0: x + +0.0, where -0 + +0 is +0)
        std::vector<std::tuple<Instruction *, Value *, bool>> flushes;
        while (!work.empty())
        {
            BasicBlock *bb = work.back();
            work.pop_back();
            if (!done.insert(bb).second)
                continue;
            bool ieee = in[bb];
            for (Instruction &i : *bb)
            {
                auto *ci = dyn_cast<CallInst>(&i);
                if (ci && ci->getCalledFunction() && ci->getCalledFunction()->getName() == "llvm.amdgcn.s.setreg")
                {
                    auto *hw = dyn_cast<ConstantInt>(ci->getArgOperand(0));
                    auto *v = dyn_cast<ConstantInt>(ci->getArgOperand(1));
                    if (hw && v && hw->getZExtValue() == 6401)
                        ieee = (v->getZExtValue() & 3) != 0;
                    continue;
                }
                if (!i.getType()->isFloatTy() || (ieee && !g_fp_ftz))
                    continue;
                unsigned op = 0;
                if (auto *bo = dyn_cast<BinaryOperator>(&i))
                    op = bo->getOpcode();
                else if (auto *cfp = dyn_cast<ConstrainedFPIntrinsic>(&i))
                    switch (cfp->getIntrinsicID())
                    {
                    case Intrinsic::experimental_constrained_fmul: op = Instruction::FMul; break;
                    case Intrinsic::experimental_constrained_fdiv: op = Instruction::FDiv; break;
                    case Intrinsic::experimental_constrained_fadd: op = Instruction::FAdd; break;
                    case Intrinsic::experimental_constrained_fsub: op = Instruction::FSub; break;
                    default: break;
                    }
                if (!op)
                    continue;
                Value *a = i.getOperand(0), *b = i.getOperand(1);
                auto is = [](Value *v, double d) {
                    auto *c = dyn_cast<ConstantFP>(v);
                    return c && c->getValueAPF().bitwiseIsEqual(APFloat((float)d));
                };
                auto isNegZero = [](Value *v) {
                    auto *c = dyn_cast<ConstantFP>(v);
                    return c && c->isNegativeZeroValue();
                };
                auto isPosZero = [](Value *v) {
                    auto *c = dyn_cast<ConstantFP>(v);
                    return c && c->isZero() && !c->isNegative();
                };
                IRBuilder<> ib(&i);
                if (op == Instruction::FMul && (is(b, 1.0) || is(a, 1.0)))
                    flushes.push_back({&i, is(b, 1.0) ? a : b, false});
                else if (op == Instruction::FMul && (is(b, -1.0) || is(a, -1.0)))
                    flushes.push_back({&i, ib.CreateFNeg(is(b, -1.0) ? a : b), false});
                else if (op == Instruction::FDiv && is(b, 1.0))
                    flushes.push_back({&i, a, false});
                else if (op == Instruction::FAdd && (isNegZero(b) || isNegZero(a)))
                    flushes.push_back({&i, isNegZero(b) ? a : b, false});
                else if (op == Instruction::FSub && isPosZero(b))
                    flushes.push_back({&i, a, false});
                else if (op == Instruction::FAdd && (isPosZero(b) || isPosZero(a)))
                    flushes.push_back({&i, isPosZero(b) ? a : b, true});
                else if (op == Instruction::FSub && isNegZero(b))
                    flushes.push_back({&i, a, true});
            }
            for (BasicBlock *s : successors(bb))
                if (!in.count(s))
                {
                    in[s] = ieee;
                    work.push_back(s);
                }
        }
        for (auto &[i, x, posZero] : flushes)
        {
            IRBuilder<> ib(i);
            Value *bits = ib.CreateBitCast(x, ib.getInt32Ty());
            Value *sub = ib.CreateICmpEQ(ib.CreateAnd(bits, 0x7f800000), ib.getInt32(0));
            Value *zero = posZero ? (Value *)ib.getInt32(0) : ib.CreateAnd(bits, 0x80000000);
            Value *r = ib.CreateBitCast(ib.CreateSelect(sub, zero, bits), i->getType());
            // (a NaN x: the operation's NaN, as the GPU gives it)
            r = ib.CreateSelect(ib.CreateFCmpUNO(x, x), ib.CreateFAdd(x, x), r);
            i->replaceAllUsesWith(r);
            i->eraseFromParent();
        }
    }
}

static void hideSourceNaNs(Module &m)
{
    std::vector<std::pair<Instruction *, unsigned>> work;
    for (Function &f : m)
        for (Instruction &i : instructions(f))
            for (unsigned k = 0; k < i.getNumOperands(); k++)
                if (auto *cf = dyn_cast<ConstantFP>(i.getOperand(k)); cf && cf->isNaN() && cf->getType()->isFloatTy())
                    work.push_back({&i, k});
    for (auto [i, k] : work)
    {
        auto *cf = cast<ConstantFP>(i->getOperand(k));
        Type *t = cf->getType();
        Type *it = IntegerType::get(m.getContext(), t->getPrimitiveSizeInBits());
        std::string name = "__zluda_nan_keep." + std::to_string(t->getTypeID()) + "." + std::to_string(it->getIntegerBitWidth());
        FunctionCallee keep = m.getOrInsertFunction(name, FunctionType::get(t, {it}, false));
        if (auto *fn = dyn_cast<Function>(keep.getCallee()))
        {
            fn->setDoesNotThrow();
            fn->setDoesNotAccessMemory();
            fn->setWillReturn();
        }
        Instruction *at = i;
        if (auto *phi = dyn_cast<PHINode>(i))
            at = phi->getIncomingBlock(k)->getTerminator();
        IRBuilder<> b(at);
        Value *v = b.CreateCall(keep, {ConstantInt::get(it, cf->getValueAPF().bitcastToAPInt())});
        i->setOperand(k, v);
    }
}

static void canonicalizeFoldedNaNs(Module &m)
{
    for (Function &f : m)
        for (Instruction &i : instructions(f))
            for (unsigned k = 0; k < i.getNumOperands(); k++)
                if (auto *cf = dyn_cast<ConstantFP>(i.getOperand(k)); cf && cf->isNaN() && cf->getType()->isFloatTy())
                {
                    const fltSemantics &sem = cf->getValueAPF().getSemantics();
                    APInt bits = cf->getValueAPF().bitcastToAPInt();
                    if (bits != APFloat::getQNaN(sem).bitcastToAPInt())
                        continue;
                    APInt canon = APInt::getSignedMaxValue(bits.getBitWidth());
                    i.setOperand(k, ConstantFP::get(cf->getType(), APFloat(sem, canon)));
                }
    std::vector<Function *> keeps;
    for (Function &f : m)
        if (f.getName().starts_with("__zluda_nan_keep."))
            keeps.push_back(&f);
    for (Function *fn : keeps)
    {
        std::vector<CallInst *> calls;
        for (User *u : fn->users())
            if (auto *ci = dyn_cast<CallInst>(u))
                calls.push_back(ci);
        for (CallInst *ci : calls)
        {
            auto *bits = cast<ConstantInt>(ci->getArgOperand(0));
            ci->replaceAllUsesWith(ConstantFP::get(ci->getType(), APFloat(ci->getType()->getFltSemantics(), bits->getValue())));
            ci->eraseFromParent();
        }
        if (fn->use_empty())
            fn->eraseFromParent();
    }
}

// Strict mode on the AGX backend (+canonical-nan, AGXUsage.rst): the backend gives every NaN result of a conversion
// the canonical NaN of its type itself (and leaves the check out where every use canonicalizes its own NaN results,
// -agx-canonical-nan-at-uses). The helper library's own canonicalization of a conversion, x != x ? canonical : x
// (cvt.inc cvt_fast: cvt.f32.f16, cvt.rn.f16.f32), is then the same value, and as a select of a constant it hides
// the conversion from the backend's analysis: an fma of a converted half kept a compare-select for each operand.
// The select is dropped where its condition is x's NaN test, or the NaN test of the conversion's operand (a
// conversion's result is NaN exactly where its operand is). Fast mode drops them too: its NaN results keep the
// hardware's bit patterns (compile.rs FpMode), so the select only costs a compare-select per converted value.
// (ZLUDA_AIR_KEEP_CVT_NAN=1 keeps them.)
static void dropBackendCanonicalNaNs(Module &m)
{
    if (getenv("ZLUDA_AIR_KEEP_CVT_NAN"))
        return;
    auto isCanonical = [](Value *v, Type *t) {
        unsigned w = t->getPrimitiveSizeInBits();
        if (auto *cf = dyn_cast<ConstantFP>(v))
            return cf->getType() == t && cf->getValueAPF().bitcastToAPInt() == APInt::getSignedMaxValue(w);
        if (auto *ci = dyn_cast<ConstantInt>(v))
            return ci->getBitWidth() == w && ci->getValue() == APInt::getSignedMaxValue(w);
        return false;
    };
    // the NaN test of a (true where a is NaN: uno a, a or uno a, k with k not a NaN; false there: ord / oeq a, a);
    // returns a, and whether the condition is true on NaN
    auto nanTest = [](Value *c, bool *onNaN) -> Value * {
        auto *fc = dyn_cast<FCmpInst>(c);
        if (!fc)
            return nullptr;
        Value *a = fc->getOperand(0), *b = fc->getOperand(1);
        auto *kb = dyn_cast<ConstantFP>(b);
        bool same = a == b || (kb && !kb->isNaN());
        if (!same)
            return nullptr;
        switch (fc->getPredicate())
        {
        case FCmpInst::FCMP_UNO:
            *onNaN = true;
            return a;
        case FCmpInst::FCMP_UNE:
            if (a != b)
                return nullptr;
            *onNaN = true;
            return a;
        case FCmpInst::FCMP_ORD:
            *onNaN = false;
            return a;
        case FCmpInst::FCMP_OEQ:
            if (a != b)
                return nullptr;
            *onNaN = false;
            return a;
        default:
            return nullptr;
        }
    };
    std::vector<SelectInst *> work;
    for (Function &f : m)
        for (Instruction &i : instructions(f))
            if (auto *sel = dyn_cast<SelectInst>(&i))
                work.push_back(sel);
    for (SelectInst *sel : work)
    {
        bool onNaN = false;
        Value *tested = nanTest(sel->getCondition(), &onNaN);
        if (!tested)
            continue;
        Value *k = onNaN ? sel->getTrueValue() : sel->getFalseValue();
        Value *x = onNaN ? sel->getFalseValue() : sel->getTrueValue();
        Value *conv = x;
        if (auto *bc = dyn_cast<BitCastInst>(x); bc && x->getType()->isIntegerTy())
            conv = bc->getOperand(0);
        auto *ci = dyn_cast<CastInst>(conv);
        if (!ci || (!isa<FPExtInst>(ci) && !isa<FPTruncInst>(ci)) || ci->getType()->isVectorTy())
            continue;
        if (!ci->getType()->isFloatTy() && !ci->getType()->isHalfTy())
            continue;
        if (!isCanonical(k, ci->getType()))
            continue;
        if (tested != ci && tested != ci->getOperand(0))
            continue;
        sel->replaceAllUsesWith(x);
        sel->eraseFromParent();
    }
}

// alloca / stacksave / stackrestore (ptx/lib/metal_impl/memory.inc): a per-thread stack, an entry-block alloca of
// each kernel, and its stack offset (the stack grows down from its end)
static void resolveLocalStack(Module &m)
{
    Function *base = m.getFunction("__zluda_metal_local_stack");
    Function *sp = m.getFunction("__zluda_metal_local_sp");
    const unsigned size = 2048;
    std::map<Function *, std::pair<Value *, Value *>> perKernel;
    for (Function *ph : {base, sp})
    {
        if (!ph)
            continue;
        std::vector<CallInst *> calls;
        for (User *u : ph->users())
            if (auto *ci = dyn_cast<CallInst>(u))
                calls.push_back(ci);
        for (CallInst *ci : calls)
        {
            Function *f = ci->getFunction();
            auto it = perKernel.find(f);
            if (it == perKernel.end())
            {
                IRBuilder<> b(&*f->getEntryBlock().getFirstInsertionPt());
                AllocaInst *stack = b.CreateAlloca(ArrayType::get(b.getInt8Ty(), size), amd::Private, nullptr, "ptx.stack");
                stack->setAlignment(Align(64));
                AllocaInst *off = b.CreateAlloca(b.getInt32Ty(), amd::Private, nullptr, "ptx.sp");
                b.CreateStore(b.getInt32(size), off);
                it = perKernel.emplace(f, std::make_pair((Value *)stack, (Value *)off)).first;
            }
            Value *v = ph == base ? it->second.first : it->second.second;
            if (v->getType() != ci->getType())
                v = new AddrSpaceCastInst(v, ci->getType(), "", ci);
            ci->replaceAllUsesWith(v);
            ci->eraseFromParent();
        }
    }
}

// Generic addresses that stay unresolved (PTX ISA 6.4.1.1 generic windows): a cvta of a .shared or .local address whose
// generic value escapes static resolution (it goes through memory, or through integer arithmetic PointerRecovery
// cannot follow) is the object's 32-bit address in a window of the generic address space, and the generic loads and
// stores of the function then test the windows at run time. Only functions with such an escaping address pay for the
// test; ordinary global-memory code is unchanged. A local window access is relative to one private object of the
// function (the one whose address escapes).
// the PTX module's own .global and .const definitions (before the helper library is linked): they stay alive when
// unused (the host reaches them with cuModuleGetGlobal), and the .const ones live in the device-globals buffer too
static std::set<std::string> g_ptxVars;
static const uint64_t GW_SHARED = 0x01000000, GW_LOCAL = 0x02000000, GW_SIZE = 0x01000000;
static std::set<Function *> g_windowed;
static void scanGenericWindows(Module &m)
{
    g_windowed.clear();
    for (Function &f : m)
        for (Instruction &i : instructions(f))
            if (auto *asc = dyn_cast<AddrSpaceCastInst>(&i))
                if (asc->getDestAddressSpace() == amd::Flat &&
                    (asc->getSrcAddressSpace() == amd::Shared || asc->getSrcAddressSpace() == amd::Private))
                    g_windowed.insert(&f);
}
static void resolveGenericWindows(Module &m)
{
    LLVMContext &c = m.getContext();
    Type *i64 = Type::getInt64Ty(c), *i32 = Type::getInt32Ty(c), *i8 = Type::getInt8Ty(c);
    for (Function *f : g_windowed)
    {
        Value *shBase = nullptr, *loBase = nullptr;
        SmallVector<AddrSpaceCastInst *, 8> casts;
        for (Instruction &i : instructions(*f))
            if (auto *asc = dyn_cast<AddrSpaceCastInst>(&i))
                if (asc->getDestAddressSpace() == amd::Flat &&
                    (asc->getSrcAddressSpace() == amd::Shared || asc->getSrcAddressSpace() == amd::Private))
                    casts.push_back(asc);
        for (AddrSpaceCastInst *asc : casts)
        {
            Value *src = asc->getPointerOperand();
            bool sh = asc->getSrcAddressSpace() == amd::Shared;
            Value *obj = getUnderlyingObject(src);
            if (sh && !shBase)
                shBase = obj;
            if (!sh && !loBase)
                loBase = obj;
            IRBuilder<> b(asc);
            // a shared address is its 32-bit offset; a local one its distance from the function's first escaping
            // private object (biased to the window's middle): private addresses need not fit 32 bits (the Linux
            // software backend's are host stack addresses)
            Value *off = sh ? b.CreateZExt(b.CreatePtrToInt(src, i32), i64)
                            : b.CreateAdd(b.CreateSub(b.CreatePtrToInt(src, i64), b.CreatePtrToInt(loBase, i64)),
                                          ConstantInt::get(i64, GW_SIZE / 2));
            Value *g = b.CreateIntToPtr(b.CreateAdd(off, ConstantInt::get(i64, sh ? GW_SHARED : GW_LOCAL)), asc->getType());
            asc->replaceAllUsesWith(g);
            asc->eraseFromParent();
        }
        // the generic accesses: the window of the address at run time
        SmallVector<Instruction *, 16> acc;
        for (Instruction &i : instructions(*f))
        {
            Value *p = nullptr;
            if (auto *ld = dyn_cast<LoadInst>(&i))
                p = ld->getPointerOperand();
            else if (auto *st = dyn_cast<StoreInst>(&i))
                p = st->getPointerOperand();
            else if (auto *rmw = dyn_cast<AtomicRMWInst>(&i))
                p = rmw->getPointerOperand();
            else if (auto *cx = dyn_cast<AtomicCmpXchgInst>(&i))
                p = cx->getPointerOperand();
            if (p && p->getType()->getPointerAddressSpace() == amd::Flat)
                acc.push_back(&i);
        }
        for (Instruction *i : acc)
        {
            unsigned opIdx = isa<StoreInst>(i) ? 1 : 0;
            Value *p = i->getOperand(opIdx);
            BasicBlock *bb = i->getParent();
            BasicBlock *join = bb->splitBasicBlock(i, "gw.join");
            bb->getTerminator()->eraseFromParent();
            IRBuilder<> b(bb);
            Value *x = b.CreatePtrToInt(p, i64);
            // the global access stays the original instruction (moved into its own block)
            BasicBlock *glBB = BasicBlock::Create(c, "gw.global", f, join);
            i->removeFromParent();
            i->insertInto(glBB, glBB->end());
            BranchInst::Create(join, glBB);
            SmallVector<std::pair<Value *, BasicBlock *>, 3> results;
            if (!i->getType()->isVoidTy())
                results.push_back({i, glBB});
            BasicBlock *next = glBB;
            for (int w = 0; w < 2; w++)
            {
                Value *base = w == 0 ? loBase : shBase;
                if (!base)
                    continue;
                uint64_t wb = w == 0 ? GW_LOCAL : GW_SHARED;
                unsigned as = w == 0 ? amd::Private : amd::Shared;
                BasicBlock *test = BasicBlock::Create(c, "gw.test", f, next);
                BasicBlock *hit = BasicBlock::Create(c, w == 0 ? "gw.local" : "gw.shared", f, next);
                IRBuilder<> tb(test);
                Value *rel = tb.CreateSub(x, ConstantInt::get(i64, wb));
                tb.CreateCondBr(tb.CreateICmpULT(rel, ConstantInt::get(i64, GW_SIZE)), hit, next);
                IRBuilder<> hb(hit);
                Value *boff = w == 0 ? hb.CreateSub(rel, ConstantInt::get(i64, GW_SIZE / 2))
                                     : hb.CreateSExt(hb.CreateSub(hb.CreateTrunc(rel, i32), hb.CreatePtrToInt(base, i32)), i64);
                Value *q = hb.CreateGEP(i8, base, boff);
                if (q->getType()->getPointerAddressSpace() != as)
                    q = hb.CreateAddrSpaceCast(q, PointerType::get(c, as));
                Instruction *cl = i->clone();
                cl->setOperand(opIdx, q);
                hb.Insert(cl);
                hb.CreateBr(join);
                if (!i->getType()->isVoidTy())
                    results.push_back({cl, hit});
                next = test;
            }
            BranchInst::Create(next, bb);
            if (!i->getType()->isVoidTy())
            {
                IRBuilder<> jb(&*join->getFirstInsertionPt());
                PHINode *phi = jb.CreatePHI(i->getType(), results.size());
                SmallVector<Use *, 8> uses;
                for (Use &u : i->uses())
                    uses.push_back(&u);
                for (auto &[v, from] : results)
                    phi->addIncoming(v, from);
                for (Use *u : uses)
                    if (u->getUser() != phi)
                        u->set(phi);
            }
        }
    }
}

// isspacep (ptx/lib/metal_impl/memory.inc): `__zluda_metal_isspacep(generic pointer, kind)` is decided from the
// pointer's provenance after PointerRecovery (AGX has no generic addressing: every generic access must resolve
// statically anyway). kind: 0 global, 1 shared::cta, 2 local, 3 const, 4 param, 5 shared::cluster. A pointer
// without a known object (an integer from memory or a parameter) is a global address.
static void resolveIsSpacep(Module &m)
{
    Function *f = m.getFunction("__zluda_metal_isspacep");
    if (!f)
        return;
    bool hasConst = false;
    for (GlobalVariable &gv : m.globals())
        if (gv.getAddressSpace() == amd::Constant && !gv.isDeclaration() && g_ptxVars.count(gv.getName().str()))
            hasConst = true;
    std::vector<CallInst *> calls;
    for (User *u : f->users())
        if (auto *ci = dyn_cast<CallInst>(u))
            calls.push_back(ci);
    for (CallInst *ci : calls)
    {
        Value *p = ci->getArgOperand(0);
        for (int guard = 0; guard < 64; guard++)
        {
            p = p->stripPointerCasts();
            if (auto *g = dyn_cast<GEPOperator>(p))
                p = g->getPointerOperand();
            else
                break;
        }
        unsigned as = p->getType()->getPointerAddressSpace();
        int space = 0;
        if (as == amd::Shared)
            space = 1;
        else if (as == amd::Private)
            space = 2;
        else if (as == amd::Constant || as == amd::Constant32)
            space = isa<Argument>(p) ? 4 : 3;
        if (space == 0 && !isa<GlobalValue>(p) && !isa<Argument>(p))
        {
            // .address_size 32: a .const variable's address is the value of its hidden kernel argument
            // (ptx/src/pass/convert_32bit_to_64bit.rs: parameter attribute "zluda-const32"), plus offsets
            Value *v = p;
            for (int guard = 0; guard < 64; guard++)
            {
                if (auto *o = dyn_cast<Operator>(v); o && (o->getOpcode() == Instruction::IntToPtr ||
                                                           o->getOpcode() == Instruction::PtrToInt ||
                                                           o->getOpcode() == Instruction::ZExt ||
                                                           o->getOpcode() == Instruction::Trunc ||
                                                           o->getOpcode() == Instruction::BitCast))
                    v = o->getOperand(0);
                else if (auto *bo = dyn_cast<BinaryOperator>(v);
                         bo && (bo->getOpcode() == Instruction::Add || bo->getOpcode() == Instruction::Sub) &&
                         isa<ConstantInt>(bo->getOperand(1)))
                    v = bo->getOperand(0);
                else if (auto *g = dyn_cast<GEPOperator>(v))
                    v = g->getPointerOperand();
                else
                    break;
            }
            if (auto *ld = dyn_cast<LoadInst>(v))
                if (auto *a = dyn_cast<Argument>(ld->getPointerOperand()->stripPointerCasts());
                    a && a->getParent()->getAttributes().hasParamAttr(a->getArgNo(), "zluda-const32"))
                    space = 3;
        }
        uint64_t kind = cast<ConstantInt>(ci->getArgOperand(1))->getZExtValue();
        // the kernel-parameter window lies inside the .global window (PTX ISA 6.4.1.1)
        bool r = kind == 5 ? space == 1 : kind == 0 ? space == 0 || space == 4 : (uint64_t)space == kind;
        Value *arg = ci->getArgOperand(0);
        bool unknown = space == 0 && !isa<GlobalValue>(p) && !isa<Argument>(p);
        if (space == 3)
            r = kind == 3;
        if (unknown && hasConst && (kind == 0 || kind == 3))
        {
            // an address of unknown origin: the module's .const variables are a range of the device-globals buffer
            // (__zluda_metal_const_window, decided by the kernel wrappers)
            IRBuilder<> b(ci);
            Value *x = b.CreatePtrToInt(arg, b.getInt64Ty());
            FunctionCallee cw = m.getOrInsertFunction("__zluda_metal_const_window", b.getInt1Ty(), b.getInt64Ty());
            Value *in = b.CreateCall(cw, {x});
            if (kind == 0)
            {
                in = b.CreateNot(in);
                if (g_windowed.count(ci->getFunction()))
                    for (uint64_t base : {GW_SHARED, GW_LOCAL})
                        in = b.CreateAnd(in, b.CreateICmpUGE(b.CreateSub(x, b.getInt64(base)), b.getInt64(GW_SIZE)));
            }
            ci->replaceAllUsesWith(b.CreateZExt(in, ci->getType()));
            ci->eraseFromParent();
            continue;
        }
        if (space == 0 && !isa<GlobalValue>(p) && !isa<Argument>(p) && g_windowed.count(ci->getFunction()) && kind <= 2)
        {
            // an address of unknown origin in a function with generic windows: test the windows
            IRBuilder<> b(ci);
            Value *x = b.CreatePtrToInt(arg, b.getInt64Ty());
            auto in = [&](uint64_t base) {
                return b.CreateICmpULT(b.CreateSub(x, b.getInt64(base)), b.getInt64(GW_SIZE));
            };
            Value *v = kind == 1 ? in(GW_SHARED) : kind == 2 ? in(GW_LOCAL) : b.CreateNot(b.CreateOr(in(GW_SHARED), in(GW_LOCAL)));
            ci->replaceAllUsesWith(b.CreateZExt(v, ci->getType()));
            ci->eraseFromParent();
            continue;
        }
        GlobalVariable *block = m.getGlobalVariable("__zluda_cta_shared", true);
        MDNode *md = block ? block->getMetadata("zluda.cluster") : nullptr;
        Value *repl = ConstantInt::get(ci->getType(), r);
        if (md && space == 1 && (kind == 1 || kind == 5))
        {
            // with clusters, the CTA of a shared address is decided at run time: rebuild the address as a
            // threadgroup pointer (the GEPs above the object) and compare its offset in the cluster's copies
            uint64_t stride = mdconst::extract<ConstantInt>(md->getOperand(0))->getZExtValue();
            uint64_t n = mdconst::extract<ConstantInt>(md->getOperand(1))->getZExtValue();
            SmallVector<GEPOperator *, 4> geps;
            Value *q = arg;
            for (int guard = 0; guard < 64; guard++)
            {
                if (auto *o = dyn_cast<Operator>(q); o && (o->getOpcode() == Instruction::AddrSpaceCast || o->getOpcode() == Instruction::BitCast))
                    q = o->getOperand(0);
                else if (auto *g = dyn_cast<GEPOperator>(q))
                {
                    geps.push_back(g);
                    q = g->getPointerOperand();
                }
                else
                    break;
            }
            IRBuilder<> b(ci);
            Value *sp = q;
            for (auto it = geps.rbegin(); it != geps.rend(); ++it)
            {
                SmallVector<Value *, 4> idx((*it)->idx_begin(), (*it)->idx_end());
                sp = b.CreateGEP((*it)->getSourceElementType(), sp, idx);
            }
            Value *off = b.CreateSub(b.CreatePtrToInt(sp, b.getInt32Ty()), b.CreatePtrToInt(block, b.getInt32Ty()));
            Value *in = b.CreateICmpULT(off, b.getInt32(stride * n));
            if (kind == 1)
            {
                Type *i32 = b.getInt32Ty();
                FunctionCallee tpos = m.getOrInsertFunction("__zluda_metal_thread_position_in_threadgroup", i32, i32);
                FunctionCallee tptg = m.getOrInsertFunction("__zluda_metal_threads_per_threadgroup", i32, i32);
                Value *self = b.CreateUDiv(b.CreateCall(tpos, {b.getInt32(2)}),
                                           b.CreateUDiv(b.CreateCall(tptg, {b.getInt32(2)}), b.getInt32(n)));
                in = b.CreateAnd(in, b.CreateICmpEQ(b.CreateUDiv(off, b.getInt32(stride)), self));
            }
            repl = b.CreateZExt(in, ci->getType());
        }
        ci->replaceAllUsesWith(repl);
        ci->eraseFromParent();
        if (auto *i = dyn_cast<Instruction>(arg))
            RecursivelyDeleteTriviallyDeadInstructions(i);
    }
}

class PointerRecovery
{
public:
    explicit PointerRecovery(Function &f) : f(f), dl(f.getParent()->getDataLayout()) {}

    // integer pointer arithmetic that folded into constant expressions (on module-scope variables) is expanded
    // into instructions, which the recovery below handles
    static bool hasIntToPtr(Constant *c)
    {
        auto *ce = dyn_cast<ConstantExpr>(c);
        if (!ce)
            return false;
        if (ce->getOpcode() == Instruction::IntToPtr)
            return true;
        for (Value *op : ce->operands())
            if (auto *oc = dyn_cast<Constant>(op))
                if (hasIntToPtr(oc))
                    return true;
        return false;
    }
    static Instruction *expandConstant(ConstantExpr *ce, Instruction *before)
    {
        Instruction *ni = ce->getAsInstruction();
        ni->insertBefore(before);
        for (unsigned i = 0; i < ni->getNumOperands(); i++)
            if (auto *oc = dyn_cast<ConstantExpr>(ni->getOperand(i)))
                if (hasIntToPtr(oc))
                    ni->setOperand(i, expandConstant(oc, ni));
        return ni;
    }
    bool expandConstants()
    {
        bool changed = false;
        SmallVector<Instruction *, 32> users;
        for (Instruction &i : instructions(f))
            users.push_back(&i);
        for (Instruction *i : users)
            for (unsigned k = 0; k < i->getNumOperands(); k++)
                if (auto *ce = dyn_cast<ConstantExpr>(i->getOperand(k)))
                    if (hasIntToPtr(ce))
                    {
                        Instruction *at = i;
                        if (auto *phi = dyn_cast<PHINode>(i))
                            at = phi->getIncomingBlock(k)->getTerminator();
                        i->setOperand(k, expandConstant(ce, at));
                        changed = true;
                    }
        return changed;
    }

    bool run()
    {
        bool changed = expandConstants();
        SmallVector<Instruction *, 32> worklist;
        for (Instruction &i : instructions(f))
            if (isa<IntToPtrInst>(i) || isa<AddrSpaceCastInst>(i) || isa<ICmpInst>(i))
                worklist.push_back(&i);
        for (Instruction *i : worklist)
        {
            if (auto *cmp = dyn_cast<ICmpInst>(i))
            {
                // compare pointers instead of their integer values
                Value *a = cmp->getOperand(0), *c = cmp->getOperand(1);
                if (!recoverable(a) || !recoverable(c))
                    continue;
                Value *pa = recover(a), *pc = recover(c);
                if (!pa || !pc || pa->getType() != pc->getType())
                    continue;
                IRBuilder<> b(cmp);
                Value *repl = b.CreateICmp(cmp->getPredicate(), pa, pc);
                cmp->replaceAllUsesWith(repl);
                cmp->eraseFromParent();
                changed = true;
            }
            else if (auto *itp = dyn_cast<IntToPtrInst>(i))
            {
                if (!recoverable(itp->getOperand(0)))
                    continue;
                Value *p = recover(itp->getOperand(0));
                if (!p)
                    continue;
                IRBuilder<> b(itp);
                Value *repl = castTo(b, p, cast<PointerType>(itp->getType()));
                itp->replaceAllUsesWith(repl);
                itp->eraseFromParent();
                changed = true;
            }
            else if (auto *asc = dyn_cast<AddrSpaceCastInst>(i))
            {
                // addrspacecast (inttoptr x to ptr) to ptr addrspace(N) -> inttoptr x to ptr addrspace(N)
                if (auto *itp = dyn_cast<IntToPtrInst>(asc->getOperand(0)))
                {
                    IRBuilder<> b(asc);
                    Value *repl = b.CreateIntToPtr(itp->getOperand(0), asc->getType());
                    asc->replaceAllUsesWith(repl);
                    asc->eraseFromParent();
                    changed = true;
                }
            }
        }
        return changed;
    }

private:
    Function &f;
    const DataLayout &dl;
    std::map<Value *, Value *> memo;
    // values whose recovery is under way (a loop: p = phi(start, p + step) reached from p + step), and the phi
    // operands that wait for them
    std::set<Value *> inProgress;
    std::map<Value *, std::vector<std::pair<PHINode *, unsigned>>> pendingPhi;

    // the pointer under addrspacecasts (cvta: the generic address of a shared or local object keeps the
    // provenance of that object)
    static Value *stripCasts(Value *p)
    {
        while (auto *o = dyn_cast<AddrSpaceCastOperator>(p))
            p = o->getPointerOperand();
        return p;
    }

    Value *castTo(IRBuilder<> &b, Value *p, PointerType *t)
    {
        if (p->getType() == t)
            return p;
        return b.CreateAddrSpaceCast(p, t);
    }

    static Instruction *insertionPointAfter(Value *v, Function &f)
    {
        if (auto *i = dyn_cast<Instruction>(v))
        {
            if (auto *phi = dyn_cast<PHINode>(i))
                return &*phi->getParent()->getFirstInsertionPt();
            return i->getNextNode();
        }
        return &*f.getEntryBlock().getFirstInsertionPt();
    }

    // Address space of the pointer an integer value derives from (without
    // creating any IR); ~0u if it does not derive from a single pointer
    unsigned baseAddressSpace(Value *v, SmallPtrSetImpl<Value *> &visiting)
    {
        if (auto *pti = dyn_cast<PtrToIntOperator>(v))
            return stripCasts(pti->getPointerOperand())->getType()->getPointerAddressSpace();
        if (!visiting.insert(v).second)
            return ~1u; // cycle: neutral element
        if (Value *x = identityAnd(v))
            return baseAddressSpace(x, visiting);
        if (Value *x = addressZExt(v))
        {
            unsigned a = baseAddressSpace(x, visiting);
            return a == amd::Shared || a == amd::Private || a == ~1u ? a : ~0u;
        }
        if (auto *bo = dyn_cast<BinaryOperator>(v))
        {
            if (bo->getOpcode() == Instruction::Add || bo->getOpcode() == Instruction::Sub ||
                (bo->getOpcode() == Instruction::Or && cast<PossiblyDisjointInst>(bo)->isDisjoint()))
            {
                // pointer + offset: one side carries the provenance (a cycle
                // through a phi counts as the pointer side)
                unsigned a = baseAddressSpace(bo->getOperand(0), visiting);
                if (a < ~1u)
                    return a;
                unsigned b = bo->getOpcode() == Instruction::Sub ? ~0u : baseAddressSpace(bo->getOperand(1), visiting);
                if (b < ~1u)
                    return b;
                if (a == ~1u || b == ~1u)
                    return ~1u;
            }
            return ~0u;
        }
        if (auto *ce = dyn_cast<ConstantExpr>(v))
        {
            if (ce->getOpcode() == Instruction::Add)
            {
                unsigned a = baseAddressSpace(ce->getOperand(0), visiting);
                return a < ~1u ? a : baseAddressSpace(ce->getOperand(1), visiting);
            }
            return ~0u;
        }
        if (auto *phi = dyn_cast<PHINode>(v))
        {
            unsigned as = ~1u;
            for (Value *in : phi->incoming_values())
            {
                unsigned a = baseAddressSpace(in, visiting);
                if (a == ~0u)
                    return ~0u;
                if (a == ~1u)
                    continue;
                if (as != ~1u && as != a)
                    return ~0u;
                as = a;
            }
            return as;
        }
        if (auto *sel = dyn_cast<SelectInst>(v))
        {
            unsigned a = baseAddressSpace(sel->getTrueValue(), visiting);
            unsigned b = baseAddressSpace(sel->getFalseValue(), visiting);
            return a == b ? a : ~0u;
        }
        return ~0u;
    }

    // `zext i32 x`: threadgroup and thread addresses are 32-bit (PTX's .shared / .local addresses, `mov.u32 %r,
    // sdata`), widened for a 64-bit inttoptr; on every address in the window the widening is the identity (the
    // checks of the caller keep it to those address spaces)
    static Value *addressZExt(Value *v)
    {
        auto *z = dyn_cast<ZExtInst>(v);
        if (!z || !z->getSrcTy()->isIntegerTy(32))
            return nullptr;
        return z->getOperand(0);
    }

    // `x & C` that keeps every bit x can have (a 32-bit pointer zero-extended, known alignment): x
    Value *identityAnd(Value *v)
    {
        auto *bo = dyn_cast<BinaryOperator>(v);
        if (!bo || bo->getOpcode() != Instruction::And)
            return nullptr;
        auto *c = dyn_cast<ConstantInt>(bo->getOperand(1));
        if (!c)
            return nullptr;
        KnownBits kb = computeKnownBits(bo->getOperand(0), dl);
        // threadgroup and thread addresses are 32-bit
        SmallPtrSet<Value *, 16> visiting;
        unsigned as = baseAddressSpace(bo->getOperand(0), visiting);
        if ((as == amd::Shared || as == amd::Private) && kb.getBitWidth() > 32)
            kb.Zero.setBitsFrom(32);
        if ((~c->getValue() & ~kb.Zero).isZero())
            return bo->getOperand(0);
        return nullptr;
    }

    bool recoverable(Value *v)
    {
        SmallPtrSet<Value *, 16> visiting;
        return baseAddressSpace(v, visiting) < ~1u;
    }

    // Returns a pointer equivalent of integer `v`, or nullptr
    Value *recover(Value *v)
    {
        auto it = memo.find(v);
        if (it != memo.end())
            return it->second;
        memo[v] = nullptr; // cycle guard for non-phi values
        inProgress.insert(v);
        Value *result = nullptr;
        if (auto *pti = dyn_cast<PtrToIntInst>(v))
        {
            result = stripCasts(pti->getOperand(0));
        }
        else if (auto *ce = dyn_cast<ConstantExpr>(v))
        {
            if (ce->getOpcode() == Instruction::PtrToInt)
                result = stripCasts(ce->getOperand(0));
            else if (ce->getOpcode() == Instruction::Add)
            {
                for (unsigned side = 0; side < 2 && !result; side++)
                    if (auto *base = dyn_cast_or_null<Constant>(recover(ce->getOperand(side))))
                        result = ConstantExpr::getGetElementPtr(Type::getInt8Ty(f.getContext()), base,
                                                                ce->getOperand(1 - side));
            }
        }
        else if (Value *x = identityAnd(v))
        {
            result = recover(x);
        }
        else if (Value *x = addressZExt(v))
        {
            SmallPtrSet<Value *, 16> visiting;
            unsigned as = baseAddressSpace(v, visiting);
            if (as == amd::Shared || as == amd::Private)
                result = recover(x);
        }
        else if (auto *bo = dyn_cast<BinaryOperator>(v))
        {
            if (bo->getOpcode() == Instruction::Add || bo->getOpcode() == Instruction::Sub ||
                bo->getOpcode() == Instruction::Or)
            {
                for (unsigned side = 0; side < 2 && !result; side++)
                {
                    if (side == 1 && bo->getOpcode() == Instruction::Sub)
                        break;
                    // `or` is only an add if the operands have no common bits; we
                    // accept it only with the `disjoint` flag
                    if (bo->getOpcode() == Instruction::Or && !cast<PossiblyDisjointInst>(bo)->isDisjoint())
                        break;
                    Value *base = recover(bo->getOperand(side));
                    if (!base)
                        continue;
                    Value *offset = bo->getOperand(1 - side);
                    IRBuilder<> b(bo);
                    if (bo->getOpcode() == Instruction::Sub)
                        offset = b.CreateNeg(offset);
                    result = b.CreateGEP(b.getInt8Ty(), base, offset);
                }
            }
        }
        else if (auto *phi = dyn_cast<PHINode>(v))
        {
            SmallPtrSet<Value *, 16> visiting;
            unsigned as = baseAddressSpace(phi, visiting);
            if (as >= ~1u)
                return nullptr;
            PHINode *np = PHINode::Create(PointerType::get(f.getContext(), as), phi->getNumIncomingValues(),
                                          phi->getName() + ".ptr", phi);
            memo[v] = np;
            for (unsigned i = 0; i < phi->getNumIncomingValues(); i++)
            {
                Value *iv = phi->getIncomingValue(i);
                Value *in = recover(iv);
                if (!in && inProgress.count(iv))
                {
                    np->addIncoming(PoisonValue::get(np->getType()), phi->getIncomingBlock(i));
                    pendingPhi[iv].push_back({np, i});
                    continue;
                }
                if (!in || in->getType() != np->getType())
                {
                    if (getenv("ZLUDA_AIR_DEBUG_PHI"))
                    {
                        errs() << "incoming " << i << ": " << *phi->getIncomingValue(i) << " -> " << (in ? toString(in) : "null")
                               << " want as " << as << "\n";
                        f.print(errs());
                    }
                    fail("inconsistent pointer provenance through phi: " + toString(phi));
                }
                np->addIncoming(in, phi->getIncomingBlock(i));
            }
            result = np;
        }
        else if (auto *sel = dyn_cast<SelectInst>(v))
        {
            Value *t = recover(sel->getTrueValue());
            Value *fv = recover(sel->getFalseValue());
            if (t && fv && t->getType() == fv->getType())
            {
                IRBuilder<> b(sel);
                result = b.CreateSelect(sel->getCondition(), t, fv);
            }
        }
        memo[v] = result;
        inProgress.erase(v);
        if (auto pit = pendingPhi.find(v); pit != pendingPhi.end())
        {
            for (auto &[np, i] : pit->second)
            {
                if (!result || result->getType() != np->getType())
                    fail("inconsistent pointer provenance through phi: " + toString(np));
                np->setIncomingValue(i, result);
            }
            pendingPhi.erase(pit);
        }
        return result;
    }
};

// ---------------------------------------------------------------------------
// Address space remapping (AMDGPU numbering -> AIR numbering), done in place
// ---------------------------------------------------------------------------
Constant *remapConstant(Constant *c)
{
    Type *nt = mapType(c->getType());
    if (nt == c->getType())
        return c;
    if (isa<GlobalValue>(c))
        return c; // globals are mutated in place
    if (isa<PoisonValue>(c))
        return PoisonValue::get(nt);
    if (isa<UndefValue>(c))
        return UndefValue::get(nt);
    if (c->isNullValue())
        return Constant::getNullValue(nt);
    // an integer address (a comparison folded through an offset: p - 768 == 0 is p == inttoptr -768)
    if (auto *ce = dyn_cast<ConstantExpr>(c); ce && ce->getOpcode() == Instruction::IntToPtr)
        return ConstantExpr::getIntToPtr(ce->getOperand(0), nt);
    fail("cannot remap address space of constant: " + toString(c));
}

// Spilled shared memory (g_spillShared): every .shared variable (the program's, the helper library's, a cluster's
// __zluda_cta_shared) becomes a slice of the executing CTA's region of per-CTA device memory,
// __zluda_metal_spill_memory(bytes) (resolved with the kernel's entry point, after the tensor family's per-CTA
// memory), the dynamic shared memory last (every extern .shared array at its start). A shared address stays its
// offset in the region: before the address spaces are remapped (shared becoming device) the conversions between
// shared pointers and integers are recorded, after it they become base-relative (fixSpilledShared).
static std::vector<std::pair<Instruction *, Value *>> g_spillConversions; // (ptrtoint / inttoptr, the region's base)
static uint64_t g_spillBytes = 0;
static void spillShared(Module &m)
{
    g_spillConversions.clear();
    g_spillBytes = 0;
    if (g_spillShared == UINT64_MAX)
        return;
    LLVMContext &c = m.getContext();
    const DataLayout &dl = m.getDataLayout();
    std::vector<std::pair<GlobalVariable *, uint64_t>> vars; // (variable, offset)
    std::vector<GlobalVariable *> dyn;
    uint64_t off = 0;
    for (GlobalVariable &gv : m.globals())
    {
        if (gv.getAddressSpace() != amd::Shared || gv.use_empty())
            continue;
        if (auto *at = dyn_cast<ArrayType>(gv.getValueType()); at && at->getNumElements() == 0)
        {
            dyn.push_back(&gv);
            continue;
        }
        uint64_t al = std::max<uint64_t>(gv.getAlign() ? gv.getAlign()->value() : 1,
                                         dl.getABITypeAlign(gv.getValueType()).value());
        off = alignTo(off, std::max<uint64_t>(al, 4));
        vars.push_back({&gv, off});
        off += dl.getTypeAllocSize(gv.getValueType());
    }
    uint64_t dynOff = alignTo(off, 16);
    for (GlobalVariable *gv : dyn)
        vars.push_back({gv, dynOff});
    g_spillBytes = alignTo(std::max<uint64_t>(dynOff + g_spillShared, 16), 16);
    {
        SmallVector<Constant *, 16> cs;
        for (auto &[gv, o] : vars)
            cs.push_back(gv);
        convertUsersOfConstantsToInstructions(cs);
    }
    Type *i8 = Type::getInt8Ty(c);
    PointerType *gp = PointerType::get(c, amd::Global), *sp = PointerType::get(c, amd::Shared);
    std::map<Function *, Value *> bases;
    auto baseOf = [&](Function *f) -> Value * {
        auto it = bases.find(f);
        if (it != bases.end())
            return it->second;
        IRBuilder<> b(&*f->getEntryBlock().getFirstInsertionPt());
        FunctionCallee hook = m.getOrInsertFunction("__zluda_metal_spill_memory",
                                                    FunctionType::get(b.getInt64Ty(), {b.getInt32Ty()}, false));
        Value *v = b.CreateIntToPtr(b.CreateCall(hook, {b.getInt32((uint32_t)g_spillBytes)}), gp, "zluda.spill");
        return bases[f] = v;
    };
    for (Function &f : m)
        for (Instruction &i : instructions(f))
        {
            if (auto *p2i = dyn_cast<PtrToIntInst>(&i); p2i && p2i->getPointerAddressSpace() == amd::Shared)
                g_spillConversions.push_back({&i, baseOf(&f)});
            else if (auto *i2p = dyn_cast<IntToPtrInst>(&i); i2p && i2p->getAddressSpace() == amd::Shared)
                g_spillConversions.push_back({&i, baseOf(&f)});
            else if (auto *asc = dyn_cast<AddrSpaceCastInst>(&i);
                     asc && (asc->getSrcAddressSpace() == amd::Shared) != (asc->getDestAddressSpace() == amd::Shared))
                fail("shared memory beyond the threadgroup memory: a generic shared pointer remains in " + f.getName());
        }
    for (auto &[gv, o] : vars)
    {
        std::map<Function *, Value *> at;
        SmallVector<Use *, 16> uses;
        for (Use &u : gv->uses())
            uses.push_back(&u);
        for (Use *u : uses)
        {
            auto *ui = dyn_cast<Instruction>(u->getUser());
            if (!ui)
                fail("shared memory beyond the threadgroup memory: a constant use of " + gv->getName());
            Function *f = ui->getFunction();
            Value *&v = at[f];
            if (!v)
            {
                auto *base = cast<Instruction>(baseOf(f));
                IRBuilder<> b(base->getNextNode());
                // (shared again until the address spaces are remapped: then a no-op cast, removed)
                v = b.CreateAddrSpaceCast(b.CreateConstInBoundsGEP1_64(i8, base, o), sp);
            }
            u->set(v);
        }
        gv->eraseFromParent();
    }
}

static void fixSpilledShared(Module &m)
{
    for (auto &[i, base] : g_spillConversions)
    {
        IRBuilder<> b(i);
        Type *i64 = b.getInt64Ty();
        Value *r;
        if (auto *p2i = dyn_cast<PtrToIntInst>(i))
            r = b.CreateZExtOrTrunc(b.CreateSub(b.CreatePtrToInt(p2i->getPointerOperand(), i64), b.CreatePtrToInt(base, i64)),
                                    p2i->getType());
        else
            r = b.CreateGEP(b.getInt8Ty(), base, b.CreateZExtOrTrunc(i->getOperand(0), i64));
        i->replaceAllUsesWith(r);
        i->eraseFromParent();
    }
    g_spillConversions.clear();
    if (g_spillShared == UINT64_MAX)
        return;
    // the barriers order device memory too
    for (Function &f : m)
        for (Instruction &i : instructions(f))
            if (auto *ci = dyn_cast<CallInst>(&i))
                if (Function *callee = ci->getCalledFunction();
                    callee && (callee->getName() == "air.wg.barrier" || callee->getName() == "air.simdgroup.barrier"))
                {
                    IRBuilder<> b(ci);
                    ci->setArgOperand(0, b.CreateOr(ci->getArgOperand(0), b.getInt32(1)));
                }
}

void remapAddressSpaces(Module &m)
{
    LLVMContext &ctx = m.getContext();
    // 1. No pointer-typed constant expressions may survive: turn them into instructions
    {
        SmallVector<Constant *, 16> consts;
        for (GlobalVariable &gv : m.globals())
            consts.push_back(&gv);
        for (Function &f : m)
            consts.push_back(&f);
        convertUsersOfConstantsToInstructions(consts);
    }
    for (GlobalVariable &gv : m.globals())
    {
        if (gv.hasInitializer() && mapType(gv.getInitializer()->getType()) != gv.getInitializer()->getType())
            fail("global initializers holding pointers are not supported: " + gv.getName());
        if (mapType(gv.getValueType()) != gv.getValueType())
            fail("globals holding pointers are not supported: " + gv.getName());
    }
    // 2. Functions: new signatures
    std::vector<Function *> functions;
    for (Function &f : m)
        functions.push_back(&f);
    std::map<Function *, Function *> replaced;
    for (Function *f : functions)
    {
        FunctionType *ft = f->getFunctionType();
        FunctionType *nft = cast<FunctionType>(mapType(ft));
        if (nft == ft)
            continue;
        Function *nf = Function::Create(nft, f->getLinkage(), f->getAddressSpace(), "", &m);
        nf->copyAttributesFrom(f);
        nf->setCallingConv(f->getCallingConv());
        nf->takeName(f);
        // byref/byval attribute types are value types, they don't contain pointers here
        nf->splice(nf->end(), f);
        for (unsigned i = 0; i < f->arg_size(); i++)
        {
            Argument *oa = f->getArg(i);
            Argument *na = nf->getArg(i);
            na->takeName(oa);
            oa->mutateType(na->getType());
            oa->replaceAllUsesWith(na);
        }
        replaced[f] = nf;
    }
    // 3. Globals: mutate the pointer type in place (globals are not uniqued)
    for (GlobalVariable &gv : m.globals())
        gv.mutateType(PointerType::get(ctx, mapAddressSpace(gv.getAddressSpace())));
    // 4. Instructions
    for (Function &f : m)
    {
        for (Instruction &i : instructions(f))
        {
            for (Use &u : i.operands())
            {
                if (auto *c = dyn_cast<Constant>(u.get()))
                {
                    if (auto *oldF = dyn_cast<Function>(c))
                    {
                        auto it = replaced.find(oldF);
                        if (it != replaced.end())
                            u.set(it->second);
                        continue;
                    }
                    Constant *nc = remapConstant(c);
                    if (nc != c)
                        u.set(nc);
                }
            }
            i.mutateType(mapType(i.getType()));
            if (auto *ci = dyn_cast<CallBase>(&i))
                ci->mutateFunctionType(cast<FunctionType>(mapType(ci->getFunctionType())));
            if (auto *ai = dyn_cast<AllocaInst>(&i))
                ai->setAllocatedType(mapType(ai->getAllocatedType()));
            if (auto *gep = dyn_cast<GetElementPtrInst>(&i))
            {
                gep->setSourceElementType(mapType(gep->getSourceElementType()));
                gep->setResultElementType(mapType(gep->getResultElementType()));
            }
        }
    }
    for (auto &[of, nf] : replaced)
    {
        if (!of->use_empty())
        {
            of->mutateType(nf->getType());
            of->replaceAllUsesWith(nf);
        }
        of->eraseFromParent();
    }
    // 5. Address space casts that became no-ops
    for (Function &f : m)
    {
        SmallVector<AddrSpaceCastInst *, 8> dead;
        for (Instruction &i : instructions(f))
            if (auto *asc = dyn_cast<AddrSpaceCastInst>(&i))
                if (asc->getSrcAddressSpace() == asc->getDestAddressSpace())
                    dead.push_back(asc);
        for (auto *asc : dead)
        {
            asc->replaceAllUsesWith(asc->getOperand(0));
            asc->eraseFromParent();
        }
    }
    // 6. Re-mangle overloaded intrinsics (llvm.memcpy.p0.p5.i64 -> llvm.memcpy.p0.p0.i64 ...)
    std::vector<Function *> intrinsics;
    for (Function &f : m)
        if (f.isIntrinsic())
            intrinsics.push_back(&f);
    for (Function *f : intrinsics)
    {
        if (auto nf = Intrinsic::remangleIntrinsicFunction(f))
        {
            f->replaceAllUsesWith(*nf);
            f->eraseFromParent();
        }
    }
    m.setDataLayout(AIR_DATALAYOUT);
    m.setTargetTriple(AIR_TRIPLE);
}

// ---------------------------------------------------------------------------
// Instruction / intrinsic lowering to AIR
// ---------------------------------------------------------------------------
std::string airTypeSuffix(Type *t)
{
    if (auto *vt = dyn_cast<FixedVectorType>(t))
        return "v" + std::to_string(vt->getNumElements()) + airTypeSuffix(vt->getElementType());
    if (t->isHalfTy())
        return "f16";
    if (t->isFloatTy())
        return "f32";
    if (t->isDoubleTy())
        return "f64";
    if (t->isBFloatTy())
        return "bf16";
    if (t->isIntegerTy())
        return "i" + std::to_string(t->getIntegerBitWidth());
    fail("no AIR type suffix for type");
}

FunctionCallee airFunction(Module &m, StringRef name, Type *ret, ArrayRef<Type *> params)
{
    FunctionCallee callee = m.getOrInsertFunction(name, FunctionType::get(ret, params, false));
    if (auto *f = dyn_cast<Function>(callee.getCallee()))
    {
        f->addFnAttr(Attribute::NoUnwind);
        f->addFnAttr(Attribute::WillReturn);
    }
    return callee;
}

Value *callAir(IRBuilder<> &b, StringRef name, Type *ret, ArrayRef<Value *> args)
{
    SmallVector<Type *, 4> types;
    for (Value *a : args)
        types.push_back(a->getType());
    Module &m = *b.GetInsertBlock()->getModule();
    return b.CreateCall(airFunction(m, name, ret, types), args);
}

// MSL memory_order / thread_scope encodings used by the air.atomic.* intrinsics
constexpr unsigned MEMORY_ORDER_RELAXED = 0;
constexpr unsigned MEMORY_ORDER_SEQ_CST = 5;
constexpr unsigned SCOPE_THREADGROUP = 1;
constexpr unsigned SCOPE_DEVICE = 2;

const char *atomicSpace(unsigned as)
{
    switch (as)
    {
    case air::Device:
        return "global";
    case air::Threadgroup:
        return "local";
    default:
        fail("atomic operation on unsupported address space " + Twine(as));
    }
}

unsigned atomicScope(unsigned as) { return as == air::Threadgroup ? SCOPE_THREADGROUP : SCOPE_DEVICE; }

// CAS-based emulation of an atomic read-modify-write that AIR has no intrinsic for
Value *emitCasLoop(IRBuilder<> &b, Value *ptr, Type *valTy, function_ref<Value *(IRBuilder<> &, Value *)> op);

Value *emitCmpXchgStrong(IRBuilder<> &b, Value *ptr, Value *cmp, Value *desired, Value **successOut)
{
    if (cmp->getType()->isIntegerTy(8) || cmp->getType()->isIntegerTy(16))
    {
        // no 8 / 16-bit compare-exchange: a 32-bit one on the containing word
        Type *t = cmp->getType();
        Value *off = b.CreateAnd(b.CreatePtrToInt(ptr, b.getInt64Ty()), 3);
        Value *base = b.CreateGEP(b.getInt8Ty(), ptr, b.CreateNeg(off));
        Value *shift = b.CreateTrunc(b.CreateShl(off, 3), b.getInt32Ty());
        Value *mask = b.CreateShl(b.getInt32((1u << t->getIntegerBitWidth()) - 1), shift);
        Value *old32 = emitCasLoop(b, base, b.getInt32Ty(), [&](IRBuilder<> &lb, Value *old) -> Value * {
            Value *cur = lb.CreateTrunc(lb.CreateLShr(old, shift), t);
            Value *upd = lb.CreateOr(lb.CreateAnd(old, lb.CreateNot(mask)),
                                     lb.CreateShl(lb.CreateZExt(desired, lb.getInt32Ty()), shift));
            return lb.CreateSelect(lb.CreateICmpEQ(cur, cmp), upd, old);
        });
        Value *observed = b.CreateTrunc(b.CreateLShr(old32, shift), t);
        if (successOut)
            *successOut = b.CreateICmpEQ(observed, cmp);
        return observed;
    }
    // air.atomic.*.cmpxchg.weak.iN(ptr object, ptr(thread) expected, iN desired,
    //                               i32 order_success, i32 order_failure, i32 scope, i1 volatile)
    // returns the value it found (as the open floor library declares it; declared returning i1 instead, Metal's
    // compiler crashes on an M2 Max) and leaves it in *expected. It has not been seen to fail spuriously on Apple
    // GPUs (and a spurious failure, reading the expected value, cannot be told from a success through this form):
    // one call is the strong compare-exchange.
    Function *f = b.GetInsertBlock()->getParent();
    Type *t = cmp->getType();
    unsigned as = ptr->getType()->getPointerAddressSpace();
    IRBuilder<> entryB(&*f->getEntryBlock().getFirstInsertionPt());
    AllocaInst *expected = entryB.CreateAlloca(t, nullptr, "cmpxchg.expected");
    b.CreateStore(cmp, expected);
    std::string name = std::string("air.atomic.") + atomicSpace(as) + ".cmpxchg.weak." + airTypeSuffix(t);
    Value *observed = callAir(b, name, t,
                              {ptr, expected, desired, b.getInt32(MEMORY_ORDER_RELAXED), b.getInt32(MEMORY_ORDER_RELAXED),
                               b.getInt32(atomicScope(as)), b.getTrue()});
    if (successOut)
        *successOut = b.CreateICmpEQ(observed, cmp);
    return observed;
}

Value *emitCasLoop(IRBuilder<> &b, Value *ptr, Type *valTy, function_ref<Value *(IRBuilder<> &, Value *)> op)
{
    Function *f = b.GetInsertBlock()->getParent();
    LLVMContext &ctx = f->getContext();
    Type *intTy = IntegerType::get(ctx, valTy->getPrimitiveSizeInBits());
    if (intTy->getIntegerBitWidth() < 32)
    {
        // 8 / 16-bit read-modify-write: on the containing 32-bit word
        Value *off = b.CreateAnd(b.CreatePtrToInt(ptr, b.getInt64Ty()), 3);
        Value *base = b.CreateGEP(b.getInt8Ty(), ptr, b.CreateNeg(off));
        Value *shift = b.CreateTrunc(b.CreateShl(off, 3), b.getInt32Ty());
        Value *mask = b.CreateShl(b.getInt32((1u << intTy->getIntegerBitWidth()) - 1), shift);
        Value *old32 = emitCasLoop(b, base, b.getInt32Ty(), [&](IRBuilder<> &lb, Value *old) -> Value * {
            Value *cur = lb.CreateBitCast(lb.CreateTrunc(lb.CreateLShr(old, shift), intTy), valTy);
            Value *nv = lb.CreateBitCast(op(lb, cur), intTy);
            return lb.CreateOr(lb.CreateAnd(old, lb.CreateNot(mask)), lb.CreateShl(lb.CreateZExt(nv, lb.getInt32Ty()), shift));
        });
        return b.CreateBitCast(b.CreateTrunc(b.CreateLShr(old32, shift), intTy), valTy);
    }
    unsigned as = ptr->getType()->getPointerAddressSpace();
    Value *initial = callAir(b, std::string("air.atomic.") + atomicSpace(as) + ".load." + airTypeSuffix(intTy), intTy,
                             {ptr, b.getInt32(MEMORY_ORDER_RELAXED), b.getInt32(atomicScope(as)), b.getTrue()});
    BasicBlock *pre = b.GetInsertBlock();
    BasicBlock *rest = pre->splitBasicBlock(b.GetInsertPoint(), "atomic.end");
    pre->getTerminator()->eraseFromParent();
    BasicBlock *loop = BasicBlock::Create(ctx, "atomic.loop", f, rest);
    b.SetInsertPoint(pre);
    b.CreateBr(loop);
    b.SetInsertPoint(loop);
    PHINode *old = b.CreatePHI(intTy, 2);
    old->addIncoming(initial, pre);
    Value *oldVal = b.CreateBitCast(old, valTy);
    Value *newVal = b.CreateBitCast(op(b, oldVal), intTy);
    Value *success = nullptr;
    // emitCmpXchgStrong splits the current block, which needs a terminator: a branch to the rest, which ends
    // in the "done" block below
    b.SetInsertPoint(b.CreateBr(rest));
    Value *observed = emitCmpXchgStrong(b, ptr, old, newVal, &success);
    BasicBlock *loopEnd = b.GetInsertBlock();
    BasicBlock *done;
    if (b.GetInsertPoint() == loopEnd->end())
        done = rest;
    else
    {
        done = loopEnd->splitBasicBlock(b.GetInsertPoint(), "atomic.done");
        loopEnd->getTerminator()->eraseFromParent();
    }
    b.SetInsertPoint(loopEnd);
    old->addIncoming(observed, loopEnd);
    b.CreateCondBr(success, done, loop);
    b.SetInsertPoint(done, done->begin());
    (void)rest;
    return b.CreateBitCast(old, valTy);
}

// Portable AIR for llvm-air2agx: doubles and directed-rounding constrained intrinsics are
// kept (the AIR target's air-emulate-f64 lowers them), instead of rejected / rounded to nearest.
static bool g_portable_air = false;
// Metal AIR keeping doubles: the AIR writer (llc -air-prelowered) emulates them, and with g_keep_directed the
// directed roundings too (constrained intrinsics, computed exactly in soft-f64); the Linux shim runs doubles natively
static bool g_keep_f64 = false;
static bool g_keep_directed = false;
// Metal through the AIR writer, denormals kept (all modes but fast-ftz): Apple's GPU flushes binary32 denormals,
// so the operations tagged !agx.keep-denormals become the writer's IEEE emulation (module flag air.ieee-fp32, the
// functions' f32 mode ieee; the others are marked air.flush.harmless)
// (strict mode only: fast mode keeps the hardware's operations)
static bool metalIeeeF32()
{
    return g_keep_directed && !g_portable_air && !g_fp_ftz && !g_fp_fast && !getenv("ZLUDA_METAL_FLUSH_F32");
}

// A binary32 comparison keeping denormals (Metal's compares flush them): the signed integer comparison of the
// operands' order keys (sign-magnitude as two's complement, both zeros 0), with the ordered / unordered check, which
// flushing does not change.
static void ieeeF32Compare(FCmpInst *fc)
{
    CmpInst::Predicate p = fc->getPredicate();
    if (p == CmpInst::FCMP_FALSE || p == CmpInst::FCMP_TRUE || p == CmpInst::FCMP_ORD || p == CmpInst::FCMP_UNO)
        return;
    IRBuilder<> b(fc);
    Type *ft = fc->getOperand(0)->getType();
    Type *it = ft->isVectorTy() ? (Type *)VectorType::get(b.getInt32Ty(), cast<VectorType>(ft)->getElementCount())
                                : (Type *)b.getInt32Ty();
    auto key = [&](Value *x) -> Value * {
        Value *i = b.CreateBitCast(x, it);
        Value *mag = b.CreateAnd(i, ConstantInt::get(it, 0x7fffffff));
        Value *k = b.CreateXor(i, b.CreateLShr(b.CreateAShr(i, ConstantInt::get(it, 31)), ConstantInt::get(it, 1)));
        return b.CreateSelect(b.CreateICmpEQ(mag, ConstantInt::get(it, 0)), ConstantInt::get(it, 0), k);
    };
    Value *ka = key(fc->getOperand(0)), *kb = key(fc->getOperand(1));
    CmpInst::Predicate ip;
    switch (FCmpInst::getOrderedPredicate(p))
    {
    case CmpInst::FCMP_OEQ: ip = CmpInst::ICMP_EQ; break;
    case CmpInst::FCMP_ONE: ip = CmpInst::ICMP_NE; break;
    case CmpInst::FCMP_OGT: ip = CmpInst::ICMP_SGT; break;
    case CmpInst::FCMP_OGE: ip = CmpInst::ICMP_SGE; break;
    case CmpInst::FCMP_OLT: ip = CmpInst::ICMP_SLT; break;
    case CmpInst::FCMP_OLE: ip = CmpInst::ICMP_SLE; break;
    default: return;
    }
    Value *ic = b.CreateICmp(ip, ka, kb);
    Value *ord = b.CreateFCmpORD(fc->getOperand(0), fc->getOperand(1));
    Value *r = FCmpInst::isOrdered(p) ? b.CreateAnd(ord, ic) : b.CreateOr(b.CreateNot(ord), ic);
    r->takeName(fc);
    fc->replaceAllUsesWith(r);
    fc->eraseFromParent();
}

void lowerAtomicRMW(AtomicRMWInst *rmw)
{
    IRBuilder<> b(rmw);
    Value *ptr = rmw->getPointerOperand();
    Value *val = rmw->getValOperand();
    Type *t = val->getType();
    unsigned as = rmw->getPointerAddressSpace();
    std::string prefix = std::string("air.atomic.") + atomicSpace(as) + ".";
    std::string op;
    std::string sign;
    switch (rmw->getOperation())
    {
    case AtomicRMWInst::Xchg:
        op = "xchg";
        break;
    case AtomicRMWInst::Add:
        op = "add";
        sign = "u.";
        break;
    case AtomicRMWInst::Sub:
        op = "sub";
        sign = "u.";
        break;
    case AtomicRMWInst::And:
        op = "and";
        sign = "u.";
        break;
    case AtomicRMWInst::Or:
        op = "or";
        sign = "u.";
        break;
    case AtomicRMWInst::Xor:
        op = "xor";
        sign = "u.";
        break;
    case AtomicRMWInst::Max:
        op = "max";
        sign = "s.";
        break;
    case AtomicRMWInst::Min:
        op = "min";
        sign = "s.";
        break;
    case AtomicRMWInst::UMax:
        op = "max";
        sign = "u.";
        break;
    case AtomicRMWInst::UMin:
        op = "min";
        sign = "u.";
        break;
    case AtomicRMWInst::FAdd:
        op = "add";
        break;
    case AtomicRMWInst::FSub:
        op = "sub";
        break;
    default:
        break;
    }
    Value *result = nullptr;
    bool native = !op.empty() && (t->isIntegerTy(32) || t->isIntegerTy(64) || t->isFloatTy());
    // the hardware's float atomic add flushes subnormals; PTX's atom / red .shared.add.f32 keeps them (only the
    // .global form without .noftz flushes): a compare-exchange loop with an IEEE add
    bool keepDenormals = t->isFloatTy() && as == air::Threadgroup &&
                         (rmw->getOperation() == AtomicRMWInst::FAdd || rmw->getOperation() == AtomicRMWInst::FSub);
    if (keepDenormals)
        native = false;
    // Metal's global float atomic add flushes the memory word as PTX's does, but returns the old word flushed too
    // (measured on the GPU: atom-f32-ftz); where the result is read, a compare-exchange loop with an explicitly
    // flushing add returns it exactly
    bool flushLoop = !keepDenormals && t->isFloatTy() && metalIeeeF32() && !rmw->use_empty() &&
                     (rmw->getOperation() == AtomicRMWInst::FAdd || rmw->getOperation() == AtomicRMWInst::FSub);
    if (flushLoop)
        native = false;
    if (native && t->isFloatTy() && rmw->getOperation() == AtomicRMWInst::Xchg)
        native = true;
    if (native)
    {
        std::string name = prefix + op + "." + sign + airTypeSuffix(t);
        result = callAir(b, name, t, {ptr, val, b.getInt32(MEMORY_ORDER_RELAXED), b.getInt32(atomicScope(as)), b.getTrue()});
    }
    else
    {
        auto opcode = rmw->getOperation();
        result = emitCasLoop(b, ptr, t, [&](IRBuilder<> &lb, Value *old) -> Value * {
            switch (opcode)
            {
            case AtomicRMWInst::Nand:
                return lb.CreateNot(lb.CreateAnd(old, val));
            case AtomicRMWInst::UIncWrap:
                return lb.CreateSelect(lb.CreateICmpUGE(old, val), ConstantInt::get(t, 0),
                                       lb.CreateAdd(old, ConstantInt::get(t, 1)));
            case AtomicRMWInst::UDecWrap:
                return lb.CreateSelect(
                    lb.CreateOr(lb.CreateICmpEQ(old, ConstantInt::get(t, 0)), lb.CreateICmpUGT(old, val)), val,
                    lb.CreateSub(old, ConstantInt::get(t, 1)));
            case AtomicRMWInst::FMax:
                return lb.CreateMaxNum(old, val);
            case AtomicRMWInst::FMin:
                return lb.CreateMinNum(old, val);
            case AtomicRMWInst::FAdd:
            case AtomicRMWInst::FSub:
            {
                auto ftz = [&](Value *x) -> Value * {
                    Value *tiny = lb.CreateFCmpOLT(lb.CreateUnaryIntrinsic(Intrinsic::fabs, x), ConstantFP::get(t, 0x1p-126));
                    return lb.CreateSelect(tiny, lb.CreateBinaryIntrinsic(Intrinsic::copysign, ConstantFP::get(t, 0.0), x), x);
                };
                Value *a = flushLoop ? ftz(old) : old, *v = flushLoop ? ftz(val) : val;
                Value *r = opcode == AtomicRMWInst::FAdd ? lb.CreateFAdd(a, v) : lb.CreateFSub(a, v);
                if (flushLoop)
                    return ftz(r);
                if (keepDenormals)
                    if (auto *ri = dyn_cast<Instruction>(r))
                        ri->setMetadata("agx.keep-denormals", MDNode::get(ri->getContext(), {}));
                return r;
            }
            case AtomicRMWInst::Add:
                return lb.CreateAdd(old, val);
            case AtomicRMWInst::Sub:
                return lb.CreateSub(old, val);
            case AtomicRMWInst::And:
                return lb.CreateAnd(old, val);
            case AtomicRMWInst::Or:
                return lb.CreateOr(old, val);
            case AtomicRMWInst::Xor:
                return lb.CreateXor(old, val);
            case AtomicRMWInst::Xchg:
                return val;
            case AtomicRMWInst::Max:
                return lb.CreateSelect(lb.CreateICmpSGT(old, val), old, val);
            case AtomicRMWInst::Min:
                return lb.CreateSelect(lb.CreateICmpSLT(old, val), old, val);
            case AtomicRMWInst::UMax:
                return lb.CreateSelect(lb.CreateICmpUGT(old, val), old, val);
            case AtomicRMWInst::UMin:
                return lb.CreateSelect(lb.CreateICmpULT(old, val), old, val);
            default:
                fail("unsupported atomicrmw operation");
            }
        });
    }
    rmw->replaceAllUsesWith(result);
    rmw->eraseFromParent();
}

void lowerCmpXchg(AtomicCmpXchgInst *cx)
{
    IRBuilder<> b(cx);
    Value *success = nullptr;
    Value *cmp = cx->getCompareOperand();
    Value *nv = cx->getNewValOperand();
    Type *t = cmp->getType();
    Value *ptr = cx->getPointerOperand();
    if (t->isPointerTy())
        fail("cmpxchg on pointers is not supported");
    Value *observed = emitCmpXchgStrong(b, ptr, cmp, nv, &success);
    Value *agg = UndefValue::get(cx->getType());
    agg = b.CreateInsertValue(agg, observed, 0);
    agg = b.CreateInsertValue(agg, success, 1);
    cx->replaceAllUsesWith(agg);
    cx->eraseFromParent();
}

void lowerAtomicLoadStore(Instruction *i)
{
    IRBuilder<> b(i);
    if (auto *ld = dyn_cast<LoadInst>(i))
    {
        Type *t = ld->getType();
        unsigned as = ld->getPointerAddressSpace();
        if (as != air::Device && as != air::Threadgroup)
        {
            ld->setAtomic(AtomicOrdering::NotAtomic);
            return;
        }
        Type *it = t->isFloatTy() ? b.getInt32Ty() : t;
        Value *v = callAir(b, std::string("air.atomic.") + atomicSpace(as) + ".load." + airTypeSuffix(it), it,
                           {ld->getPointerOperand(), b.getInt32(MEMORY_ORDER_RELAXED), b.getInt32(atomicScope(as)),
                            b.getTrue()});
        if (it != t)
            v = b.CreateBitCast(v, t);
        ld->replaceAllUsesWith(v);
        ld->eraseFromParent();
    }
    else if (auto *st = dyn_cast<StoreInst>(i))
    {
        Value *v = st->getValueOperand();
        unsigned as = st->getPointerAddressSpace();
        if (as != air::Device && as != air::Threadgroup)
        {
            st->setAtomic(AtomicOrdering::NotAtomic);
            return;
        }
        if (v->getType()->isFloatTy())
            v = b.CreateBitCast(v, b.getInt32Ty());
        callAir(b, std::string("air.atomic.") + atomicSpace(as) + ".store." + airTypeSuffix(v->getType()),
                b.getVoidTy(),
                {st->getPointerOperand(), v, b.getInt32(MEMORY_ORDER_RELAXED), b.getInt32(atomicScope(as)), b.getTrue()});
        st->eraseFromParent();
    }
}

// Maps an LLVM / AMDGPU intrinsic call onto AIR. Returns true when handled.
bool lowerIntrinsic(CallInst *ci)
{
    Function *callee = ci->getCalledFunction();
    if (!callee)
        return false;
    StringRef name = callee->getName();
    IRBuilder<> b(ci);
    Type *rt = ci->getType();
    auto arg = [&](unsigned i) { return ci->getArgOperand(i); };
    auto replace = [&](Value *v) {
        if (auto *vi = dyn_cast_or_null<Instruction>(v))
            if (MDNode *md = ci->getMetadata("agx.keep-denormals"))
                vi->setMetadata("agx.keep-denormals", md);
        if (v)
            ci->replaceAllUsesWith(v);
        ci->eraseFromParent();
        return true;
    };
    auto airMath = [&](StringRef base, unsigned nargs) {
        SmallVector<Value *, 3> args;
        for (unsigned i = 0; i < nargs; i++)
            args.push_back(arg(i));
        return replace(callAir(b, ("air." + base + "." + airTypeSuffix(rt)).str(), rt, args));
    };
    auto intSuffix = [&](bool isSigned) { return std::string(isSigned ? "s." : "u.") + airTypeSuffix(rt); };

    Intrinsic::ID id = callee->getIntrinsicID();
    switch (id)
    {
    case Intrinsic::not_intrinsic:
        break;
    // Kept as-is: Metal AIR uses these standard LLVM intrinsics too
    case Intrinsic::memcpy:
    case Intrinsic::memmove:
    case Intrinsic::memset:
        return false;
    case Intrinsic::lifetime_start:
    case Intrinsic::lifetime_end:
    case Intrinsic::assume:
    case Intrinsic::dbg_declare:
    case Intrinsic::dbg_value:
    case Intrinsic::dbg_label:
    case Intrinsic::trap:
    case Intrinsic::debugtrap:
    case Intrinsic::experimental_noalias_scope_decl:
    case Intrinsic::sideeffect:
    case Intrinsic::donothing:
        return replace(nullptr);
    case Intrinsic::expect:
        return replace(arg(0));
    case Intrinsic::fma:
    case Intrinsic::fmuladd:
        return airMath("fma", 3);
    case Intrinsic::fabs:
        return airMath("fabs", 1);
    case Intrinsic::sqrt:
        return airMath("sqrt", 1);
    case Intrinsic::minnum:
        return airMath("fmin", 2);
    case Intrinsic::maxnum:
        return airMath("fmax", 2);
    case Intrinsic::minimum:
    case Intrinsic::maximum:
    {
        // LLVM's minimum / maximum: a NaN operand gives NaN, and -0 < +0. AIR's fmin / fmax are
        // minnum / maxnum, so the NaN and equal-zero cases are selected explicitly.
        bool isMax = id == Intrinsic::maximum;
        Value *a = arg(0), *c = arg(1);
        Value *m = callAir(b, (std::string(isMax ? "air.fmax." : "air.fmin.") + airTypeSuffix(rt)), rt, {a, c});
        Type *it = rt->getWithNewType(IntegerType::get(rt->getContext(), rt->getScalarSizeInBits()));
        Value *ai = b.CreateBitCast(a, it), *ci2 = b.CreateBitCast(c, it);
        Value *bits = isMax ? b.CreateAnd(ai, ci2) : b.CreateOr(ai, ci2);
        Value *eq = b.CreateFCmpOEQ(a, c);
        m = b.CreateSelect(eq, b.CreateBitCast(bits, rt), m);
        Value *nan = b.CreateFCmpUNO(a, c);
        m = b.CreateSelect(nan, b.CreateFAdd(a, c), m);
        return replace(m);
    }
    case Intrinsic::copysign:
        // Metal accepts llvm.copysign as it is (there is no air.copysign)
        return false;
    case Intrinsic::floor:
        return airMath("floor", 1);
    case Intrinsic::ceil:
        return airMath("ceil", 1);
    case Intrinsic::trunc:
        return airMath("trunc", 1);
    case Intrinsic::rint:
    case Intrinsic::nearbyint:
    case Intrinsic::roundeven:
        return airMath("rint", 1);
    case Intrinsic::round:
        return airMath("round", 1);
    case Intrinsic::exp2:
        return airMath("exp2", 1);
    case Intrinsic::exp:
        return airMath("exp", 1);
    case Intrinsic::log2:
        return airMath("log2", 1);
    case Intrinsic::log:
        return airMath("log", 1);
    case Intrinsic::log10:
        return airMath("log10", 1);
    case Intrinsic::sin:
        return airMath("sin", 1);
    case Intrinsic::cos:
        return airMath("cos", 1);
    case Intrinsic::pow:
        return airMath("pow", 2);
    case Intrinsic::ctpop:
        return replace(callAir(b, "air.popcount." + airTypeSuffix(rt), rt, {arg(0)}));
    case Intrinsic::ctlz:
        return replace(callAir(b, "air.clz." + airTypeSuffix(rt), rt, {arg(0)}));
    case Intrinsic::cttz:
        return replace(callAir(b, "air.ctz." + airTypeSuffix(rt), rt, {arg(0)}));
    case Intrinsic::bitreverse:
        return replace(callAir(b, "air.reverse_bits." + airTypeSuffix(rt), rt, {arg(0)}));
    case Intrinsic::smin:
        return replace(callAir(b, "air.min." + intSuffix(true), rt, {arg(0), arg(1)}));
    case Intrinsic::smax:
        return replace(callAir(b, "air.max." + intSuffix(true), rt, {arg(0), arg(1)}));
    case Intrinsic::umin:
        return replace(callAir(b, "air.min." + intSuffix(false), rt, {arg(0), arg(1)}));
    case Intrinsic::umax:
        return replace(callAir(b, "air.max." + intSuffix(false), rt, {arg(0), arg(1)}));
    case Intrinsic::abs:
        return replace(callAir(b, "air.abs." + intSuffix(true), rt, {arg(0)}));
    case Intrinsic::sadd_sat:
    case Intrinsic::uadd_sat:
    case Intrinsic::ssub_sat:
    case Intrinsic::usub_sat:
        // Metal accepts the saturating integer intrinsics as they are
        return false;
    case Intrinsic::fshl:
    case Intrinsic::fshr:
    {
        // fshl(a, b, s) = (a << s) | (b >> (bw - s)), shift amount modulo bw
        unsigned bw = rt->getScalarSizeInBits();
        Value *bwv = ConstantInt::get(rt, bw);
        Value *s = b.CreateURem(arg(2), bwv);
        Value *inv = b.CreateSub(bwv, s);
        Value *zero = b.CreateICmpEQ(s, ConstantInt::get(rt, 0));
        Value *res;
        if (id == Intrinsic::fshl)
            res = b.CreateSelect(zero, arg(0), b.CreateOr(b.CreateShl(arg(0), s), b.CreateLShr(arg(1), inv)));
        else
            res = b.CreateSelect(zero, arg(1), b.CreateOr(b.CreateLShr(arg(1), s), b.CreateShl(arg(0), inv)));
        return replace(res);
    }
    case Intrinsic::bswap:
    {
        unsigned bytes = rt->getScalarSizeInBits() / 8;
        Value *res = ConstantInt::get(rt, 0);
        for (unsigned i = 0; i < bytes; i++)
        {
            Value *byte = b.CreateAnd(b.CreateLShr(arg(0), i * 8), ConstantInt::get(rt, 0xFF));
            res = b.CreateOr(res, b.CreateShl(byte, (bytes - 1 - i) * 8));
        }
        return replace(res);
    }
    case Intrinsic::uadd_with_overflow:
    case Intrinsic::sadd_with_overflow:
    case Intrinsic::usub_with_overflow:
    case Intrinsic::ssub_with_overflow:
    case Intrinsic::umul_with_overflow:
    case Intrinsic::smul_with_overflow:
    {
        Value *x = arg(0), *y = arg(1);
        Type *t = x->getType();
        Value *r, *ov;
        unsigned bw = t->getScalarSizeInBits();
        Type *wide = IntegerType::get(t->getContext(), bw * 2);
        switch (id)
        {
        case Intrinsic::uadd_with_overflow:
            r = b.CreateAdd(x, y);
            ov = b.CreateICmpULT(r, x);
            break;
        case Intrinsic::usub_with_overflow:
            r = b.CreateSub(x, y);
            ov = b.CreateICmpULT(x, y);
            break;
        case Intrinsic::sadd_with_overflow:
        case Intrinsic::ssub_with_overflow:
        {
            Value *w = id == Intrinsic::sadd_with_overflow ? b.CreateAdd(b.CreateSExt(x, wide), b.CreateSExt(y, wide))
                                                           : b.CreateSub(b.CreateSExt(x, wide), b.CreateSExt(y, wide));
            r = b.CreateTrunc(w, t);
            ov = b.CreateICmpNE(b.CreateSExt(r, wide), w);
            break;
        }
        case Intrinsic::umul_with_overflow:
        {
            Value *w = b.CreateMul(b.CreateZExt(x, wide), b.CreateZExt(y, wide));
            r = b.CreateTrunc(w, t);
            ov = b.CreateICmpNE(b.CreateLShr(w, bw), ConstantInt::get(wide, 0));
            break;
        }
        default:
        {
            Value *w = b.CreateMul(b.CreateSExt(x, wide), b.CreateSExt(y, wide));
            r = b.CreateTrunc(w, t);
            ov = b.CreateICmpNE(b.CreateSExt(r, wide), w);
            break;
        }
        }
        Value *agg = UndefValue::get(rt);
        agg = b.CreateInsertValue(agg, r, 0);
        agg = b.CreateInsertValue(agg, ov, 1);
        return replace(agg);
    }
    default:
        break;
    }

    // Constrained FP intrinsics (emitted when PTX uses explicit rounding modes):
    // Metal has a single rounding mode, so we drop the constraints.
    if (auto *cfp = dyn_cast<ConstrainedFPIntrinsic>(ci))
    {
        // Portable AIR (for llvm-air2agx): directed roundings stay constrained intrinsics,
        // which the AIR target's air-emulate-f64 computes exactly.
        if (g_portable_air || g_keep_directed)
        {
            auto rm = cfp->getRoundingMode();
            if (rm && *rm != RoundingMode::NearestTiesToEven && *rm != RoundingMode::Dynamic)
            {
                // Metal (soft-f64 of the writer): an invalid operation gives PTX's canonical NaN (all ones but the
                // sign), not the library's default one; a NaN operand's payload propagates
                Type *t = ci->getType();
                if (g_keep_directed && !g_portable_air && t->isFloatingPointTy() &&
                    cfp->getIntrinsicID() != Intrinsic::experimental_constrained_fcmp &&
                    cfp->getIntrinsicID() != Intrinsic::experimental_constrained_fcmps)
                {
                    IRBuilder<> ab(ci->getNextNode());
                    Value *anyNaN = ab.getFalse();
                    for (unsigned k = 0; k < ci->arg_size(); k++)
                        if (ci->getArgOperand(k)->getType() == t)
                            anyNaN = ab.CreateOr(anyNaN, ab.CreateFCmpUNO(ci->getArgOperand(k), ci->getArgOperand(k)));
                    unsigned w = t->getPrimitiveSizeInBits();
                    Constant *canon = ConstantExpr::getBitCast(
                        ConstantInt::get(IntegerType::get(ci->getContext(), w), APInt::getSignedMaxValue(w)), t);
                    Value *isNaN = ab.CreateFCmpUNO(ci, ci);
                    Value *r = ab.CreateSelect(ab.CreateAnd(isNaN, ab.CreateNot(anyNaN)), canon, ci);
                    ci->replaceUsesWithIf(r, [&](Use &u) { return u.getUser() != r && u.getUser() != isNaN; });
                }
                return true;
            }
        }
        Value *res = nullptr;
        switch (cfp->getIntrinsicID())
        {
        case Intrinsic::experimental_constrained_fadd:
            res = b.CreateFAdd(arg(0), arg(1));
            break;
        case Intrinsic::experimental_constrained_fsub:
            res = b.CreateFSub(arg(0), arg(1));
            break;
        case Intrinsic::experimental_constrained_fmul:
            res = b.CreateFMul(arg(0), arg(1));
            break;
        case Intrinsic::experimental_constrained_fdiv:
            res = b.CreateFDiv(arg(0), arg(1));
            break;
        case Intrinsic::experimental_constrained_frem:
            res = b.CreateFRem(arg(0), arg(1));
            break;
        case Intrinsic::experimental_constrained_fma:
        case Intrinsic::experimental_constrained_fmuladd:
            res = callAir(b, "air.fma." + airTypeSuffix(rt), rt, {arg(0), arg(1), arg(2)});
            break;
        case Intrinsic::experimental_constrained_sqrt:
            res = callAir(b, "air.sqrt." + airTypeSuffix(rt), rt, {arg(0)});
            break;
        case Intrinsic::experimental_constrained_fptosi:
            res = b.CreateFPToSI(arg(0), rt);
            break;
        case Intrinsic::experimental_constrained_fptoui:
            res = b.CreateFPToUI(arg(0), rt);
            break;
        case Intrinsic::experimental_constrained_sitofp:
            res = b.CreateSIToFP(arg(0), rt);
            break;
        case Intrinsic::experimental_constrained_uitofp:
            res = b.CreateUIToFP(arg(0), rt);
            break;
        case Intrinsic::experimental_constrained_fptrunc:
            res = b.CreateFPTrunc(arg(0), rt);
            break;
        case Intrinsic::experimental_constrained_fpext:
            res = b.CreateFPExt(arg(0), rt);
            break;
        case Intrinsic::experimental_constrained_fcmp:
        case Intrinsic::experimental_constrained_fcmps:
            res = b.CreateFCmp(cast<ConstrainedFPCmpIntrinsic>(cfp)->getPredicate(), arg(0), arg(1));
            break;
        case Intrinsic::experimental_constrained_rint:
        case Intrinsic::experimental_constrained_nearbyint:
        case Intrinsic::experimental_constrained_roundeven:
            res = callAir(b, "air.rint." + airTypeSuffix(rt), rt, {arg(0)});
            break;
        case Intrinsic::experimental_constrained_floor:
            res = callAir(b, "air.floor." + airTypeSuffix(rt), rt, {arg(0)});
            break;
        case Intrinsic::experimental_constrained_ceil:
            res = callAir(b, "air.ceil." + airTypeSuffix(rt), rt, {arg(0)});
            break;
        case Intrinsic::experimental_constrained_trunc:
            res = callAir(b, "air.trunc." + airTypeSuffix(rt), rt, {arg(0)});
            break;
        case Intrinsic::experimental_constrained_minnum:
        case Intrinsic::experimental_constrained_minimum:
            res = callAir(b, "air.fmin." + airTypeSuffix(rt), rt, {arg(0), arg(1)});
            break;
        case Intrinsic::experimental_constrained_maxnum:
        case Intrinsic::experimental_constrained_maximum:
            res = callAir(b, "air.fmax." + airTypeSuffix(rt), rt, {arg(0), arg(1)});
            break;
        default:
            fail("unsupported constrained FP intrinsic: " + name);
        }
        return replace(res);
    }

    if (name.starts_with("llvm.amdgcn."))
    {
        StringRef rest = name.drop_front(strlen("llvm.amdgcn."));
        if (rest.consume_front("constrained."))
        {
        }
        if (rest.starts_with("rsq"))
            return replace(callAir(b, "air.rsqrt." + airTypeSuffix(rt), rt, {arg(0)}));
        if (rest.starts_with("sqrt"))
            return replace(callAir(b, "air.sqrt." + airTypeSuffix(rt), rt, {arg(0)}));
        if (rest.starts_with("rcp"))
            return replace(b.CreateFDiv(ConstantFP::get(rt, 1.0), arg(0)));
        if (rest.starts_with("exp2"))
            return replace(callAir(b, "air.exp2." + airTypeSuffix(rt), rt, {arg(0)}));
        if (rest.starts_with("log"))
            return replace(callAir(b, "air.log2." + airTypeSuffix(rt), rt, {arg(0)}));
        if (rest == "wave.barrier")
        {
            callAir(b, "air.simdgroup.barrier", b.getVoidTy(), {b.getInt32(3), b.getInt32(4)});
            return replace(nullptr);
        }
        if (rest == "s.dcache.inv" || rest.starts_with("s.setreg") || rest.starts_with("s.sleep"))
            return replace(nullptr);
        if (rest.starts_with("mul.u24") || rest.starts_with("mul.i24") || rest.starts_with("mulhi.u24") ||
            rest.starts_with("mulhi.i24"))
        {
            bool isSigned = rest.contains(".i24");
            bool hi = rest.starts_with("mulhi");
            Type *i64 = b.getInt64Ty();
            auto ext24 = [&](Value *v) -> Value * {
                if (isSigned)
                    return b.CreateAShr(b.CreateShl(b.CreateSExt(v, i64), 40), 40);
                return b.CreateAnd(b.CreateZExt(v, i64), 0xFFFFFF);
            };
            Value *p = b.CreateMul(ext24(arg(0)), ext24(arg(1)));
            if (hi)
                p = b.CreateLShr(p, 32);
            return replace(b.CreateTrunc(p, rt));
        }
        if (rest.starts_with("udot4") || rest.starts_with("sdot4"))
        {
            bool isSigned = rest.starts_with("sdot4");
            Value *acc = arg(2);
            for (unsigned i = 0; i < 4; i++)
            {
                auto byte = [&](Value *v) -> Value * {
                    Value *x = b.CreateTrunc(b.CreateLShr(v, i * 8), b.getInt8Ty());
                    return isSigned ? b.CreateSExt(x, rt) : b.CreateZExt(x, rt);
                };
                acc = b.CreateAdd(acc, b.CreateMul(byte(arg(0)), byte(arg(1))));
            }
            return replace(acc);
        }
        fail("unsupported AMDGPU intrinsic in Metal backend: " + name);
    }
    // Newer LLVM intrinsics the emitter may name that LLVM 18 does not know
    // portable AIR: llvm-air2agx implements minimumnum / maximumnum exactly (-0 < +0, NaN ignored,
    // subnormals with !agx.keep-denormals)
    if (g_portable_air && (name.starts_with("llvm.minimumnum.") || name.starts_with("llvm.maximumnum.")))
        return false;
    if (name.starts_with("llvm.minimumnum."))
        return airMath("fmin", 2);
    if (name.starts_with("llvm.maximumnum."))
        return airMath("fmax", 2);
    // lifetime markers of a newer clang (one pointer operand) that LLVM 18 does not recognize
    if (name.starts_with("llvm.lifetime."))
        return replace(nullptr);
    if (name.starts_with("llvm."))
        fail("unsupported LLVM intrinsic in Metal backend: " + name);
    return false;
}

// ---------------------------------------------------------------------------
// Kernel wrappers
// ---------------------------------------------------------------------------
enum Builtin
{
    TidInTg,
    TgInGrid,
    TgSize,
    GridInTg,
    SimdLane,
    BuiltinCount
};

struct KernelParam
{
    uint64_t offset;
    uint64_t size;
};

struct KernelInfo
{
    std::string name;
    std::vector<KernelParam> params;
    uint64_t paramsSize = 0;
    bool dynamicShared = false;
    uint64_t staticShared = 0;
    uint64_t globalsParamOffset = UINT64_MAX;
    // offset of the hidden u32 holding the launch's dynamic shared memory size (%dynamic_smem_size), or UINT64_MAX
    uint64_t dynSmemParamOffset = UINT64_MAX;
    // Metal: the address of the per-CTA global memory in the parameters (perCtaBytes each), or UINT64_MAX
    uint64_t perCtaParamOffset = UINT64_MAX;
    uint64_t perCtaBytes = 0;
    // spilled shared memory: its offset in each CTA's per-CTA memory, and its bytes (0: none)
    uint64_t spillOffset = 0, spillBytes = 0;
    // .reqnctapercluster: the launch runs a cluster of C CTAs as one threadgroup (grid / dims, threadgroup z * C)
    uint32_t cluster[3] = {1, 1, 1};
};

// names of the PTX module's .shared variables (before the helper library is linked): the static shared memory of
// %total_smem_size counts these only

struct DeviceGlobal
{
    GlobalVariable *gv;
    std::string name;
    uint64_t offset;
    uint64_t size;
};

// an address in an initializer (`.global .u64 p = var + 4;`, mask forms `0xff00(var)`, PTX ISA 5.4.4): the buffer's
// address is known at load time only, the runtime writes (base + addend), masked, at `at`
struct DeviceReloc
{
    uint64_t at;
    uint64_t size;
    uint64_t addend;
    uint64_t mask; // 0: none, else (v & mask) >> ctz(mask)
};

struct DeviceGlobals
{
    std::vector<DeviceGlobal> vars;
    std::vector<uint8_t> init;
    std::vector<DeviceReloc> relocs;
    // the module's .const variables lie in [constStart, constEnd) of the buffer (isspacep.const)
    uint64_t constStart = 0, constEnd = 0;
};


struct RelocContext
{
    const std::map<const GlobalVariable *, uint64_t> *offsets = nullptr;
    std::vector<DeviceReloc> *relocs = nullptr;
    uint8_t *bufferStart = nullptr;
    std::map<uint64_t, uint64_t> masks; // flattened element index -> mask
    uint64_t leaf = 0;
};
static RelocContext *g_reloc = nullptr;

void constantToBytes(const DataLayout &dl, Constant *c, uint8_t *out)
{
    Type *t = c->getType();
    uint64_t size = dl.getTypeStoreSize(t);
    // the scalar leaves are counted in order: the initializer element index of a mask
    bool aggregate = t->isArrayTy() || t->isStructTy() || t->isVectorTy();
    if (!aggregate && g_reloc)
        g_reloc->leaf++;
    if (auto *ce = dyn_cast<ConstantExpr>(c); ce && g_reloc && t->isIntegerTy())
    {
        // ptrtoint (getelementptr (i8, @var, off)), possibly truncated
        Constant *x = ce;
        if (auto *tr = dyn_cast<ConstantExpr>(x); tr && tr->getOpcode() == Instruction::Trunc)
            x = tr->getOperand(0);
        auto *pi = dyn_cast<ConstantExpr>(x);
        if (pi && pi->getOpcode() == Instruction::PtrToInt)
        {
            APInt off(64, 0);
            const Value *base = pi->getOperand(0)->stripAndAccumulateConstantOffsets(dl, off, true);
            auto *gv = dyn_cast<GlobalVariable>(base);
            auto it = gv ? g_reloc->offsets->find(gv) : g_reloc->offsets->end();
            if (it == g_reloc->offsets->end())
                fail("an initializer holds the address of " + base->getName() +
                     ", which is not a module .global / .const variable");
            uint64_t mask = 0;
            if (auto m = g_reloc->masks.find(g_reloc->leaf - 1); m != g_reloc->masks.end())
                mask = m->second;
            memset(out, 0, size);
            g_reloc->relocs->push_back({(uint64_t)(out - g_reloc->bufferStart), size, it->second + off.getZExtValue(), mask});
            return;
        }
    }
    if (isa<UndefValue>(c) || c->isNullValue())
    {
        memset(out, 0, size);
        if (g_reloc && aggregate)
        {
            // the leaves of a zero aggregate (the element index of later masks)
            uint64_t n = 1;
            Type *e = t;
            while (e->isArrayTy() || e->isVectorTy())
            {
                n *= e->isArrayTy() ? e->getArrayNumElements() : cast<FixedVectorType>(e)->getNumElements();
                e = e->isArrayTy() ? e->getArrayElementType() : cast<VectorType>(e)->getElementType();
            }
            g_reloc->leaf += n;
        }
        return;
    }
    if (auto *ci = dyn_cast<ConstantInt>(c))
    {
        APInt v = ci->getValue();
        for (uint64_t i = 0; i < size; i++)
            out[i] = (uint8_t)v.extractBitsAsZExtValue(std::min<unsigned>(8, v.getBitWidth() - i * 8), i * 8);
        return;
    }
    if (auto *cf = dyn_cast<ConstantFP>(c))
    {
        APInt v = cf->getValueAPF().bitcastToAPInt();
        for (uint64_t i = 0; i < size; i++)
            out[i] = (uint8_t)v.extractBitsAsZExtValue(8, i * 8);
        return;
    }
    if (auto *cds = dyn_cast<ConstantDataSequential>(c))
    {
        uint64_t elemSize = dl.getTypeAllocSize(cds->getElementType());
        for (unsigned i = 0; i < cds->getNumElements(); i++)
            constantToBytes(dl, cds->getElementAsConstant(i), out + i * elemSize);
        return;
    }
    if (auto *ca = dyn_cast<ConstantAggregate>(c))
    {
        if (auto *st = dyn_cast<StructType>(t))
        {
            const StructLayout *sl = dl.getStructLayout(st);
            memset(out, 0, size);
            for (unsigned i = 0; i < ca->getNumOperands(); i++)
                constantToBytes(dl, ca->getOperand(i), out + sl->getElementOffset(i));
            return;
        }
        Type *elem = isa<ArrayType>(t) ? t->getArrayElementType() : cast<VectorType>(t)->getElementType();
        uint64_t elemSize = dl.getTypeAllocSize(elem);
        for (unsigned i = 0; i < ca->getNumOperands(); i++)
            constantToBytes(dl, ca->getOperand(i), out + i * elemSize);
        return;
    }
    fail("unsupported initializer of a device global: " + toString(c));
}

// Writable module-scope device variables: Metal has no program-scope device
// memory, so they live in one buffer allocated by the runtime per module.
DeviceGlobals collectDeviceGlobals(Module &m)
{
    const DataLayout &dl = m.getDataLayout();
    DeviceGlobals result;
    uint64_t offset = 0;
    for (int pass = 0; pass < 2; pass++)
    {
        // .global variables, then the module's .const ones (one range for isspacep.const)
        if (pass == 1)
            result.constStart = offset = alignTo(offset, 16);
        for (GlobalVariable &gv : m.globals())
        {
            if (pass == 0 ? gv.getAddressSpace() != air::Device
                          : gv.getAddressSpace() != air::Constant || gv.isDeclaration() || !g_ptxVars.count(gv.getName().str()))
                continue;
            if (gv.isDeclaration())
                fail("external device variable " + gv.getName() + " is not supported");
            uint64_t align = std::max<uint64_t>(gv.getAlign().valueOrOne().value(), 16);
            uint64_t size = dl.getTypeAllocSize(gv.getValueType());
            offset = alignTo(offset, align);
            result.vars.push_back({&gv, gv.getName().str(), offset, size});
            offset += size;
        }
        if (pass == 1)
            result.constEnd = offset;
    }
    // uses inside constant expressions (getelementptr (@x, 8)) become instructions, which the
    // kernel wrappers rewrite to the device-globals buffer
    std::vector<Constant *> cs;
    for (auto &v : result.vars)
        cs.push_back(v.gv);
    convertUsersOfConstantsToInstructions(cs);
    result.init.assign(offset, 0);
    std::map<const GlobalVariable *, uint64_t> offsets;
    for (auto &v : result.vars)
        offsets[v.gv] = v.offset;
    for (auto &v : result.vars)
        if (v.gv->hasInitializer())
        {
            RelocContext rc;
            rc.offsets = &offsets;
            rc.relocs = &result.relocs;
            rc.bufferStart = result.init.data();
            if (MDNode *md = v.gv->getMetadata("zluda.init_masks"))
                for (unsigned i = 0; i + 1 < md->getNumOperands(); i += 2)
                    rc.masks[mdconst::extract<ConstantInt>(md->getOperand(i))->getZExtValue()] =
                        mdconst::extract<ConstantInt>(md->getOperand(i + 1))->getZExtValue();
            g_reloc = &rc;
            constantToBytes(dl, v.gv->getInitializer(), result.init.data() + v.offset);
            g_reloc = nullptr;
        }
    // the initializers' uses of other variables are in the bytes now
    for (auto &v : result.vars)
        if (v.gv->hasInitializer())
            v.gv->setInitializer(Constant::getNullValue(v.gv->getValueType()));
    return result;
}

MDString *mds(LLVMContext &c, StringRef s) { return MDString::get(c, s); }
Metadata *mdi(LLVMContext &c, uint32_t v) { return ConstantAsMetadata::get(ConstantInt::get(Type::getInt32Ty(c), v)); }

bool isDynamicSharedGlobal(const GlobalVariable &gv)
{
    if (gv.getAddressSpace() != air::Threadgroup)
        return false;
    Type *t = gv.getValueType();
    if (auto *at = dyn_cast<ArrayType>(t))
        return at->getNumElements() == 0;
    return false;
}

// `u` uses a pointer of another address space than `p` (a .const variable moved to the device-globals buffer): use
// `p` instead, rebuilding the address computations above the accesses in p's address space
// phis and selects of .const pointers being retyped: the new instruction and its operands still to come
static std::map<Instruction *, std::pair<Instruction *, unsigned>> g_retypeMerge;
static void retypePointerUse(Use &u, Value *p);
static void retypeMergeOperand(Instruction *old, unsigned opNo, Value *p)
{
    auto it = g_retypeMerge.find(old);
    if (it != g_retypeMerge.end())
    {
        auto &[ni, waiting] = it->second;
        if (p->getType() != ni->getType())
            fail("pointers of different address spaces merged: " + toString(old));
        ni->setOperand(opNo, p);
        --waiting;
        return;
    }
    // the first retyped operand: the new merge (its other operands poison until they come), and at once the old
    // merge's uses (a loop's p = phi(start, p + step) gets its step through them)
    Instruction *ni;
    unsigned waiting;
    if (auto *phi = dyn_cast<PHINode>(old))
    {
        PHINode *np = PHINode::Create(p->getType(), phi->getNumIncomingValues(), phi->getName() + ".dg", phi);
        for (unsigned i = 0; i < phi->getNumIncomingValues(); i++)
            np->addIncoming(PoisonValue::get(p->getType()), phi->getIncomingBlock(i));
        ni = np;
        waiting = phi->getNumIncomingValues();
    }
    else
    {
        auto *sel = cast<SelectInst>(old);
        ni = SelectInst::Create(sel->getCondition(), PoisonValue::get(p->getType()), PoisonValue::get(p->getType()),
                                sel->getName() + ".dg", sel);
        waiting = 2;
    }
    ni->setOperand(opNo, p);
    g_retypeMerge.emplace(old, std::make_pair(ni, waiting - 1));
    SmallVector<Use *, 8> uses;
    for (Use &ou : old->uses())
        uses.push_back(&ou);
    for (Use *ou : uses)
        retypePointerUse(*ou, ni);
}
static void retypePointerUse(Use &u, Value *p)
{
    auto *user = cast<Instruction>(u.getUser());
    if (isa<PHINode>(user) || (isa<SelectInst>(user) && u.getOperandNo() > 0))
    {
        retypeMergeOperand(user, u.getOperandNo(), p);
        return;
    }
    if ((isa<LoadInst>(user) && u.getOperandNo() == 0) || (isa<StoreInst>(user) && u.getOperandNo() == 1) ||
        (isa<AtomicRMWInst>(user) && u.getOperandNo() == 0) || (isa<AtomicCmpXchgInst>(user) && u.getOperandNo() == 0) ||
        isa<PtrToIntInst>(user))
    {
        u.set(p);
        return;
    }
    if (auto *gep = dyn_cast<GetElementPtrInst>(user); gep && u.getOperandNo() == 0)
    {
        IRBuilder<> b(gep);
        SmallVector<Value *, 4> idx(gep->idx_begin(), gep->idx_end());
        Value *ng = b.CreateGEP(gep->getSourceElementType(), p, idx, gep->getName(), gep->isInBounds());
        SmallVector<Use *, 8> uses;
        for (Use &gu : gep->uses())
            uses.push_back(&gu);
        for (Use *gu : uses)
            retypePointerUse(*gu, ng);
        if (gep->use_empty())
            gep->eraseFromParent();
        return;
    }
    if (auto *asc = dyn_cast<AddrSpaceCastInst>(user); asc && asc->getType() == p->getType())
    {
        asc->replaceAllUsesWith(p);
        asc->eraseFromParent();
        return;
    }
    fail("unsupported use of a .const variable's address: " + toString(user));
}

// Integer threadgroup addresses as PTX's: offsets from 0 in the CTA's shared window. Metal's threadgroup pointers
// convert to its own addresses (static variables from 0x10000, the dynamic threadgroup argument at 0x80000000 and
// up), which round-trip but are not the offsets PTX programs compute with (alignment tests, %reserved_smem_offset_*,
// tensor descriptors' addr >> 4). Each variable's range maps to ZLUDA's own layout: the PTX program's .shared
// variables in order from 0, the dynamic shared memory after them at most 256-aligned (sreg.inc's smem_reserved),
// the helper library's own variables from 0x40000000 (never addressed by the program); and back.
static void mapThreadgroupAddresses(Module &m, Function *w, Value *dynArg)
{
    const DataLayout &dl = m.getDataLayout();
    struct Range
    {
        Value *ptr;
        uint64_t size, offset;
    };
    SmallVector<GlobalVariable *, 8> ptx, helper;
    for (GlobalVariable &gv : m.globals())
    {
        if (gv.getAddressSpace() != air::Threadgroup || isDynamicSharedGlobal(gv))
            continue;
        convertUsersOfConstantsToInstructions({&gv});
        bool used = any_of(gv.users(), [&](User *u) {
            auto *i = dyn_cast<Instruction>(u);
            return i && i->getFunction() == w;
        });
        if (!used)
            continue;
        (gv.getName() == "__zluda_cta_shared" || g_ptxShared.count(gv.getName().str()) ? ptx : helper).push_back(&gv);
    }
    std::vector<Instruction *> casts;
    for (Instruction &i : instructions(w))
        if ((isa<PtrToIntInst>(i) && i.getOperand(0)->getType()->getPointerAddressSpace() == air::Threadgroup) ||
            (isa<IntToPtrInst>(i) && i.getType()->getPointerAddressSpace() == air::Threadgroup))
            casts.push_back(&i);
    if (casts.empty())
        return;
    SmallVector<Range, 8> ranges;
    uint64_t at = 0;
    auto place = [&](GlobalVariable *gv) {
        uint64_t al = gv->getAlign() ? gv->getAlign()->value() : 1;
        at = alignTo(at, al);
        uint64_t size = dl.getTypeAllocSize(gv->getValueType());
        ranges.push_back({gv, size, at});
        at += size;
    };
    for (GlobalVariable *gv : ptx)
        place(gv);
    // (the dynamic shared memory: its size is the launch's, any offset past its start belongs to it)
    uint64_t dynStart = alignTo(at, 256);
    at = 0x40000000;
    for (GlobalVariable *gv : helper)
        place(gv);
    IRBuilder<> eb(&*w->getEntryBlock().getFirstInsertionPt());
    Type *i64 = eb.getInt64Ty();
    std::vector<Value *> addrs;
    for (Range &r : ranges)
        addrs.push_back(eb.CreatePtrToInt(r.ptr, i64, "zluda_tg_addr"));
    Value *dynAddr = dynArg ? eb.CreatePtrToInt(dynArg, i64, "zluda_tg_dyn_addr") : nullptr;
    // an address outside every range: relative to the first variable (or the dynamic memory)
    Value *fallbackAddr = !addrs.empty() ? addrs[0] : dynAddr;
    uint64_t fallbackOff = !ranges.empty() ? ranges[0].offset : dynStart;
    for (Instruction *i : casts)
    {
        IRBuilder<> b(i);
        if (isa<PtrToIntInst>(i))
        {
            Value *p = b.CreatePtrToInt(i->getOperand(0), i64);
            Value *r = fallbackAddr ? b.CreateAdd(b.CreateSub(p, fallbackAddr), b.getInt64(fallbackOff)) : p;
            if (dynAddr)
                r = b.CreateSelect(b.CreateICmpUGE(p, dynAddr), b.CreateAdd(b.CreateSub(p, dynAddr), b.getInt64(dynStart)), r);
            for (size_t k = 0; k < ranges.size(); k++)
            {
                Value *d = b.CreateSub(p, addrs[k]);
                r = b.CreateSelect(b.CreateICmpULT(d, b.getInt64(ranges[k].size)), b.CreateAdd(d, b.getInt64(ranges[k].offset)), r);
            }
            i->replaceAllUsesWith(b.CreateZExtOrTrunc(r, i->getType()));
        }
        else
        {
            Value *o = b.CreateZExtOrTrunc(i->getOperand(0), i64);
            Value *r = fallbackAddr ? b.CreateAdd(b.CreateSub(o, b.getInt64(fallbackOff)), fallbackAddr) : o;
            if (dynAddr)
                r = b.CreateSelect(b.CreateICmpUGE(o, b.getInt64(dynStart)), b.CreateAdd(b.CreateSub(o, b.getInt64(dynStart)), dynAddr), r);
            for (size_t k = 0; k < ranges.size(); k++)
            {
                Value *d = b.CreateSub(o, b.getInt64(ranges[k].offset));
                r = b.CreateSelect(b.CreateICmpULT(d, b.getInt64(ranges[k].size)), b.CreateAdd(d, addrs[k]), r);
            }
            i->replaceAllUsesWith(b.CreateIntToPtr(r, i->getType()));
        }
        i->eraseFromParent();
    }
}

KernelInfo buildKernelWrapper(Module &m, Function *body, const DeviceGlobals &globals)
{
    LLVMContext &c = m.getContext();
    const DataLayout &dl = m.getDataLayout();
    KernelInfo info;
    info.name = body->getName().str();
    body->setName(info.name + ".zluda_body");
    body->setCallingConv(CallingConv::C);
    body->setLinkage(GlobalValue::InternalLinkage);

    // CUDA parameter buffer layout: every parameter at its natural (or
    // explicitly requested) alignment, in declaration order.
    uint64_t offset = 0;
    std::vector<Type *> paramTypes;
    for (Argument &a : body->args())
    {
        Type *t = a.getParamByRefType();
        if (!t)
            fail("kernel parameter without byref type in " + info.name);
        uint64_t align = std::max<uint64_t>(dl.getABITypeAlign(t).value(), a.getParamAlign().valueOrOne().value());
        uint64_t size = dl.getTypeAllocSize(t);
        offset = alignTo(offset, align);
        info.params.push_back({offset, size});
        offset += size;
        paramTypes.push_back(t);
    }
    // Device globals used by this kernel: their base address is appended to
    // the parameter buffer
    bool usesGlobals = false;
    {
        std::vector<Constant *> cs;
        for (const DeviceGlobal &g : globals.vars)
            cs.push_back(g.gv);
        convertUsersOfConstantsToInstructions(cs);
    }
    for (const DeviceGlobal &g : globals.vars)
        for (User *u : g.gv->users())
            if (auto *i = dyn_cast<Instruction>(u); i && i->getFunction() == body)
                usesGlobals = true;
    SmallVector<CallInst *, 4> constWindow;
    if (Function *cw = m.getFunction("__zluda_metal_const_window"))
        for (User *u : cw->users())
            if (auto *ci = dyn_cast<CallInst>(u); ci && ci->getFunction() == body)
                constWindow.push_back(ci);
    if (!constWindow.empty())
        usesGlobals = true;
    if (usesGlobals)
    {
        offset = alignTo(offset, 8);
        info.globalsParamOffset = offset;
        offset += 8;
    }
    bool usesDynSmemSize = false;
    if (Function *ph = m.getFunction("__zluda_metal_dynamic_smem_size"))
        for (User *u : ph->users())
            if (auto *i = dyn_cast<Instruction>(u); i && i->getFunction() == body)
                usesDynSmemSize = true;
    if (usesDynSmemSize)
    {
        offset = alignTo(offset, 4);
        info.dynSmemParamOffset = offset;
        offset += 4;
    }
    // Metal: per-CTA global memory, a buffer the launch allocates, its address among the parameters
    // (and spilled shared memory, in it)
    if (!g_portable_air)
        for (const char *hook : {"__zluda_metal_percta_memory", "__zluda_metal_spill_memory"})
            if (Function *pf = m.getFunction(hook))
                for (User *u : pf->users())
                    if (auto *i = dyn_cast<Instruction>(u); i && i->getFunction() == body && info.perCtaParamOffset == UINT64_MAX)
                    {
                        offset = alignTo(offset, 8);
                        info.perCtaParamOffset = offset;
                        offset += 8;
                    }
    // The buffer's size is its air.arg_type_size (below): llvm-air2agx passes a constant buffer that the kernel only
    // loads from within that size by reference, its bytes in uniform registers, and the AGX launcher (src/agx.rs)
    // puts the bytes of a by-reference argument there. A kind-0 argument of 8 bytes there is a buffer's address, so
    // an 8-byte block is padded to 16.
    if (offset == 8)
        offset = 16;
    info.paramsSize = offset;

    // Does the kernel use dynamic shared memory?
    GlobalVariable *dynShared = nullptr;
    for (GlobalVariable &gv : m.globals())
    {
        if (!isDynamicSharedGlobal(gv))
            continue;
        for (User *u : gv.users())
            if (auto *i = dyn_cast<Instruction>(u))
                if (i->getFunction() == body)
                    dynShared = &gv;
    }
    info.dynamicShared = dynShared != nullptr;

    // Per-CTA global memory (llvm-air2agx's hidden argument "perctamemory", AGXUsage.rst extension 8):
    // the helpers call __zluda_metal_percta_memory(bytes) for the base of the executing CTA's region
    // (the tensor family's tensor memory and wgmma scratch); the region is the largest size asked for.
    // (spilled shared memory: after the tensor family's region)
    {
        uint64_t tensorPart = 0;
        SmallVector<CallInst *, 4> spills;
        for (Instruction &i : instructions(body))
            if (auto *ci = dyn_cast<CallInst>(&i))
                if (Function *f = ci->getCalledFunction())
                {
                    if (f->getName() == "__zluda_metal_spill_memory")
                        spills.push_back(ci);
                    else if (f->getName() == "__zluda_metal_percta_memory")
                        if (auto *n = dyn_cast<ConstantInt>(ci->getArgOperand(0)))
                            tensorPart = std::max<uint64_t>(tensorPart, n->getZExtValue());
                }
        tensorPart = alignTo(tensorPart, 1024);
        for (CallInst *ci : spills)
        {
            uint64_t bytes = cast<ConstantInt>(ci->getArgOperand(0))->getZExtValue();
            IRBuilder<> sb(ci);
            FunctionCallee hook = m.getOrInsertFunction("__zluda_metal_percta_memory",
                                                        FunctionType::get(sb.getInt64Ty(), {sb.getInt32Ty()}, false));
            Value *r = sb.CreateAdd(sb.CreateCall(hook, {sb.getInt32((uint32_t)(tensorPart + bytes))}), sb.getInt64(tensorPart));
            ci->replaceAllUsesWith(r);
            ci->eraseFromParent();
            info.spillOffset = tensorPart;
            info.spillBytes = bytes;
        }
    }
    SmallVector<CallInst *, 4> perCtaCalls;
    uint64_t perCtaBytes = 0;
    for (Instruction &i : instructions(body))
        if (auto *ci = dyn_cast<CallInst>(&i))
            if (Function *f = ci->getCalledFunction(); f && f->getName() == "__zluda_metal_percta_memory")
            {
                auto *n = dyn_cast<ConstantInt>(ci->getArgOperand(0));
                if (!n)
                    fail("__zluda_metal_percta_memory with a non-constant size in " + info.name);
                perCtaBytes = std::max<uint64_t>(perCtaBytes, n->getZExtValue());
                perCtaCalls.push_back(ci);
            }
    perCtaBytes = alignTo(perCtaBytes, 1024);
    info.perCtaBytes = perCtaBytes;
    // portable AIR: llvm-air2agx's hidden argument; Metal: the parameter
    const bool perCtaArgument = !perCtaCalls.empty() && g_portable_air;

    Type *i32 = Type::getInt32Ty(c);
    Type *v3 = FixedVectorType::get(i32, 3);
    PointerType *constPtr = PointerType::get(c, air::Constant);
    PointerType *tgPtr = PointerType::get(c, air::Threadgroup);
    std::vector<Type *> wrapperParams = {constPtr, v3, v3, v3, v3, i32};
    if (dynShared)
        wrapperParams.push_back(tgPtr);
    const unsigned perCtaArg = wrapperParams.size();
    if (perCtaArgument)
        wrapperParams.push_back(PointerType::get(c, air::Device));
    Function *w = Function::Create(FunctionType::get(Type::getVoidTy(c), wrapperParams, false),
                                   GlobalValue::ExternalLinkage, info.name, &m);
    w->addFnAttr(Attribute::NoUnwind);
    w->addFnAttr("frame-pointer", "none");
    if (body->hasFnAttribute("zluda-cluster-dims-agx"))
    {
        StringRef dims = body->getFnAttribute("zluda-cluster-dims-agx").getValueAsString();
        w->addFnAttr("agx-cluster-dims", dims);
        SmallVector<StringRef, 3> parts;
        dims.split(parts, ',');
        for (unsigned d = 0; d < 3 && d < parts.size(); d++)
            parts[d].trim().getAsInteger(10, info.cluster[d]);
    }
    // .maxntid / .reqntid (the translator's "amdgpu-flat-work-group-size"="min,max"): the backend keeps the
    // kernel's registers within what max threads a threadgroup need (llvm/docs/AGXUsage.rst)
    if (body->hasFnAttribute("amdgpu-flat-work-group-size"))
    {
        auto [lo, hi] = body->getFnAttribute("amdgpu-flat-work-group-size").getValueAsString().split(',');
        unsigned n = 0;
        if (!hi.getAsInteger(10, n) && n > 0 && n <= 1024)
            w->addFnAttr("agx-max-threads-per-threadgroup", std::to_string(n));
    }
    w->addParamAttr(0, Attribute::NoUndef);
    const char *argNames[] = {"zluda_params", "tid", "ctaid", "ntid", "nctaid", "laneid", "zluda_dynamic_shared"};
    for (unsigned i = 0; i < w->arg_size() && i < 7; i++)
        w->getArg(i)->setName(argNames[i]);
    if (perCtaArgument)
    {
        w->getArg(perCtaArg)->setName("zluda_percta");
        w->addParamAttr(perCtaArg, Attribute::get(c, "agx-hidden", "perctamemory:" + std::to_string(perCtaBytes)));
    }

    BasicBlock *entry = BasicBlock::Create(c, "entry", w);
    IRBuilder<> b(entry);
    SmallVector<Value *, 8> args;
    for (unsigned i = 0; i < info.params.size(); i++)
        args.push_back(b.CreateConstInBoundsGEP1_64(b.getInt8Ty(), w->getArg(0), info.params[i].offset));
    // The helper library's threadgroup state (the mbarrier table, the named barriers, bar.red's scratch) starts zeroed
    // in the AGX model; Metal leaves threadgroup memory undefined, and a garbage mbarrier table never completes a
    // wait (the kernel spins until the GPU is reset). The threads zero it together before the kernel body, then meet
    // at a barrier every thread reaches. The PTX program's own .shared variables stay undefined, as in CUDA.
    if (!g_portable_air && !getenv("ZLUDA_METAL_NO_TG_ZERO"))
    {
        // (every helper variable the module uses: helpers that are not inlined use state the body does not; in a
        // cluster, the helper variables of each CTA's copy in __zluda_cta_shared)
        struct Range
        {
            GlobalVariable *gv;
            uint64_t offset, bytes;
        };
        SmallVector<Range, 4> state;
        const DataLayout &sdl = m.getDataLayout();
        for (GlobalVariable &gv : m.globals())
        {
            if (gv.getAddressSpace() != air::Threadgroup || isDynamicSharedGlobal(gv) || gv.use_empty())
                continue;
            if (gv.getName() == "__zluda_cta_shared")
            {
                MDNode *cl = gv.getMetadata("zluda.cluster"), *hm = gv.getMetadata("zluda.helper");
                if (!cl || !hm)
                    continue;
                uint64_t stride = mdconst::extract<ConstantInt>(cl->getOperand(0))->getZExtValue();
                uint64_t copies = mdconst::extract<ConstantInt>(cl->getOperand(1))->getZExtValue();
                for (uint64_t r = 0; r < copies; r++)
                    for (unsigned k = 0; k + 1 < hm->getNumOperands(); k += 2)
                        state.push_back({&gv, r * stride + mdconst::extract<ConstantInt>(hm->getOperand(k))->getZExtValue(),
                                         mdconst::extract<ConstantInt>(hm->getOperand(k + 1))->getZExtValue()});
            }
            else if (!g_ptxShared.count(gv.getName().str()))
                state.push_back({&gv, 0, sdl.getTypeAllocSize(gv.getValueType())});
        }
        if (!state.empty())
        {
            Value *tid = w->getArg(1), *ntid = w->getArg(3);
            auto el = [&](Value *v, unsigned k) { return b.CreateExtractElement(v, (uint64_t)k); };
            Value *flat = b.CreateAdd(el(tid, 0), b.CreateMul(el(ntid, 0), b.CreateAdd(el(tid, 1), b.CreateMul(el(ntid, 1), el(tid, 2)))));
            Value *count = b.CreateMul(el(ntid, 0), b.CreateMul(el(ntid, 1), el(ntid, 2)));
            for (const Range &rg : state)
            {
                bool words = rg.bytes % 4 == 0 && rg.offset % 4 == 0;
                Type *et = words ? b.getInt32Ty() : b.getInt8Ty();
                uint64_t n = words ? rg.bytes / 4 : rg.bytes;
                Value *base = b.CreateConstInBoundsGEP1_64(b.getInt8Ty(), rg.gv, rg.offset);
                BasicBlock *pre = b.GetInsertBlock();
                BasicBlock *loop = BasicBlock::Create(c, "zero.tg", w), *next = BasicBlock::Create(c, "zero.tg.done", w);
                b.CreateCondBr(b.CreateICmpULT(flat, b.getInt32((uint32_t)n)), loop, next);
                b.SetInsertPoint(loop);
                PHINode *i = b.CreatePHI(b.getInt32Ty(), 2);
                i->addIncoming(flat, pre);
                b.CreateStore(ConstantInt::get(et, 0), b.CreateGEP(et, base, b.CreateZExt(i, b.getInt64Ty())));
                Value *in = b.CreateAdd(i, count);
                i->addIncoming(in, loop);
                b.CreateCondBr(b.CreateICmpULT(in, b.getInt32((uint32_t)n)), loop, next);
                b.SetInsertPoint(next);
            }
            FunctionCallee bar = m.getOrInsertFunction("air.wg.barrier", FunctionType::get(b.getVoidTy(), {b.getInt32Ty(), b.getInt32Ty()}, false));
            if (auto *bf = dyn_cast<Function>(bar.getCallee()))
                bf->addFnAttr(Attribute::Convergent);
            b.CreateCall(bar, {b.getInt32(2), b.getInt32(1)})->addFnAttr(Attribute::Convergent);
        }
    }
    CallInst *call = b.CreateCall(body, args);
    b.CreateRetVoid();
    InlineFunctionInfo ifi;
    InlineResult ir = InlineFunction(*call, ifi);
    if (!ir.isSuccess())
        fail("failed to inline kernel body of " + info.name + ": " + ir.getFailureReason());
    if (body->use_empty())
        body->eraseFromParent();
    if (usesGlobals)
    {
        IRBuilder<> gb(&*w->getEntryBlock().getFirstInsertionPt());
        Value *addr = gb.CreateLoad(gb.getInt64Ty(),
                                    gb.CreateConstInBoundsGEP1_64(gb.getInt8Ty(), w->getArg(0), info.globalsParamOffset),
                                    "zluda_globals_address");
        Value *base = gb.CreateIntToPtr(addr, PointerType::get(c, air::Device), "zluda_globals");
        // isspacep.const of an address of unknown origin: in the buffer's .const range
        SmallVector<CallInst *, 4> cwCalls;
        if (Function *cw = m.getFunction("__zluda_metal_const_window"))
            for (User *u : cw->users())
                if (auto *ci = dyn_cast<CallInst>(u); ci && ci->getFunction() == w)
                    cwCalls.push_back(ci);
        for (CallInst *ci : cwCalls)
        {
            IRBuilder<> cb(ci);
            Value *rel = cb.CreateSub(ci->getArgOperand(0), cb.CreateAdd(addr, cb.getInt64(globals.constStart)));
            ci->replaceAllUsesWith(cb.CreateICmpULT(rel, cb.getInt64(globals.constEnd - globals.constStart)));
            ci->eraseFromParent();
        }
        {
            std::vector<Constant *> cs;
            for (const DeviceGlobal &g : globals.vars)
                cs.push_back(g.gv);
            convertUsersOfConstantsToInstructions(cs);
        }
        for (const DeviceGlobal &g : globals.vars)
        {
            SmallVector<Use *, 8> uses;
            for (Use &u : g.gv->uses())
                if (auto *i = dyn_cast<Instruction>(u.getUser()); i && i->getFunction() == w)
                    uses.push_back(&u);
            if (uses.empty())
                continue;
            Value *ptr = gb.CreateConstInBoundsGEP1_64(gb.getInt8Ty(), base, g.offset, g.name);
            if (ptr->getType() != g.gv->getType())
            {
                // a .const variable: its uses become device-memory accesses (AIR has no address space casts)
                for (Use *u : uses)
                    retypePointerUse(*u, ptr);
                continue;
            }
            for (Use *u : uses)
                u->set(ptr);
        }
        // the old merges (and the old address computations of a loop, which only they used) go
        SmallVector<Instruction *, 8> oldMerges;
        for (auto &[old, nw] : g_retypeMerge)
        {
            if (nw.second != 0)
                fail("a phi or select merges a .const variable's address with another pointer: " + toString(old));
            oldMerges.push_back(old);
        }
        g_retypeMerge.clear();
        for (Instruction *old : oldMerges)
            old->replaceAllUsesWith(PoisonValue::get(old->getType()));
        for (Instruction *old : oldMerges)
            RecursivelyDeleteTriviallyDeadInstructions(old);
    }

    // %dynamic_smem_size / the static .shared bytes of %total_smem_size (ptx/lib/metal_impl/sreg.inc)
    for (const char *name : {"__zluda_metal_dynamic_smem_size", "__zluda_metal_static_smem_size"})
    {
        Function *ph = m.getFunction(name);
        if (!ph)
            continue;
        SmallVector<CallInst *, 4> calls;
        for (User *u : ph->users())
            if (auto *ci = dyn_cast<CallInst>(u); ci && ci->getFunction() == w)
                calls.push_back(ci);
        if (calls.empty())
            continue;
        Value *v;
        if (StringRef(name) == "__zluda_metal_dynamic_smem_size")
        {
            IRBuilder<> gb(&*w->getEntryBlock().getFirstInsertionPt());
            v = gb.CreateLoad(gb.getInt32Ty(),
                              gb.CreateConstInBoundsGEP1_64(gb.getInt8Ty(), w->getArg(0), info.dynSmemParamOffset),
                              "zluda_dynamic_smem_size");
        }
        else
        {
            uint64_t total = 0;
            for (GlobalVariable &gv : m.globals())
            {
                if (gv.getAddressSpace() != air::Threadgroup || isDynamicSharedGlobal(gv))
                    continue;
                // (through constants too: `mov.u32 %r, sh` is a constant expression, perhaps in a constant vector)
                std::function<bool(const Value *)> usedIn = [&](const Value *v) {
                    for (const User *u : v->users())
                        if (auto *i = dyn_cast<Instruction>(u))
                        {
                            if (i->getFunction() == w)
                                return true;
                        }
                        else if (isa<Constant>(u) && !isa<GlobalValue>(u) && usedIn(u))
                            return true;
                    return false;
                };
                if (!usedIn(&gv))
                    continue;
                uint64_t size = dl.getTypeAllocSize(gv.getValueType());
                if (gv.getName() == "__zluda_cta_shared")
                {
                    if (MDNode *md = gv.getMetadata("zluda.cluster"))
                        size = mdconst::extract<ConstantInt>(md->getOperand(0))->getZExtValue();
                }
                else if (!g_ptxShared.count(gv.getName().str()))
                    continue;
                uint64_t al = gv.getAlign() ? gv.getAlign()->value() : 1;
                total = alignTo(total, al) + size;
            }
            v = ConstantInt::get(Type::getInt32Ty(c), total);
        }
        for (CallInst *ci : calls)
        {
            ci->replaceAllUsesWith(v);
            ci->eraseFromParent();
        }
    }

    // Builtins
    std::map<std::string, unsigned> builtinArg = {
        {"__zluda_metal_thread_position_in_threadgroup", 1},
        {"__zluda_metal_threadgroup_position_in_grid", 2},
        {"__zluda_metal_threads_per_threadgroup", 3},
        {"__zluda_metal_threadgroups_per_grid", 4},
        {"__zluda_metal_thread_index_in_simdgroup", 5},
    };
    SmallVector<CallInst *, 16> calls;
    for (Instruction &i : instructions(w))
        if (auto *ci = dyn_cast<CallInst>(&i))
            if (Function *f = ci->getCalledFunction())
                if (builtinArg.count(f->getName().str()))
                    calls.push_back(ci);
    for (CallInst *ci : calls)
    {
        unsigned idx = builtinArg[ci->getCalledFunction()->getName().str()];
        IRBuilder<> cb(ci);
        Value *v = w->getArg(idx);
        if (idx != 5)
            v = cb.CreateExtractElement(v, ci->getArgOperand(0));
        ci->replaceAllUsesWith(v);
        ci->eraseFromParent();
    }
    if (!perCtaCalls.empty())
    {
        // CTA c = x + nx * (y + ny * z) has the bytes from c * size
        SmallVector<CallInst *, 4> pc;
        for (Instruction &i : instructions(w))
            if (auto *ci = dyn_cast<CallInst>(&i))
                if (Function *f = ci->getCalledFunction(); f && f->getName() == "__zluda_metal_percta_memory")
                    pc.push_back(ci);
        IRBuilder<> pb(&*w->getEntryBlock().getFirstInsertionPt());
        Value *ct = w->getArg(2), *nct = w->getArg(4);
        Value *lin = pb.CreateAdd(pb.CreateExtractElement(ct, (uint64_t)0),
                                  pb.CreateMul(pb.CreateExtractElement(nct, (uint64_t)0),
                                               pb.CreateAdd(pb.CreateExtractElement(ct, 1),
                                                            pb.CreateMul(pb.CreateExtractElement(nct, 1),
                                                                         pb.CreateExtractElement(ct, 2)))));
        Value *region = perCtaArgument
                            ? pb.CreatePtrToInt(w->getArg(perCtaArg), pb.getInt64Ty())
                            : (Value *)pb.CreateLoad(pb.getInt64Ty(),
                                                     pb.CreateConstInBoundsGEP1_64(pb.getInt8Ty(), w->getArg(0),
                                                                                   info.perCtaParamOffset));
        Value *base = pb.CreateAdd(region,
                                   pb.CreateMul(pb.CreateZExt(lin, pb.getInt64Ty()), pb.getInt64(perCtaBytes)),
                                   "zluda_percta_base");
        for (CallInst *ci : pc)
        {
            ci->replaceAllUsesWith(base);
            ci->eraseFromParent();
        }
    }
    if (dynShared)
    {
        // (its address as a constant expression, e.g. a 32-bit shared address `mov.u32 %r, dyn`: an instruction
        // first, so that it reads the argument too; Metal cannot link a leftover reference to the global)
        convertUsersOfConstantsToInstructions({dynShared});
        SmallVector<Use *, 8> uses;
        for (Use &u : dynShared->uses())
            if (auto *i = dyn_cast<Instruction>(u.getUser()))
                if (i->getFunction() == w)
                    uses.push_back(&u);
        for (Use *u : uses)
            u->set(w->getArg(6));
    }
    if (!g_portable_air && !getenv("ZLUDA_METAL_RAW_TG_ADDRESSES"))
        mapThreadgroupAddresses(m, w, dynShared ? w->getArg(6) : nullptr);

    // !air.kernel metadata
    std::vector<Metadata *> argMd;
    argMd.push_back(MDNode::get(
        c, {mdi(c, 0), mds(c, "air.buffer"), mds(c, "air.location_index"), mdi(c, 0), mdi(c, 1), mds(c, "air.read"),
            mds(c, "air.address_space"), mdi(c, air::Constant), mds(c, "air.arg_type_size"),
            mdi(c, (uint32_t)std::max<uint64_t>(info.paramsSize, 1)), mds(c, "air.arg_type_align_size"), mdi(c, 1),
            mds(c, "air.arg_type_name"), mds(c, "zluda_params_t"), mds(c, "air.arg_name"), mds(c, "zluda_params")}));
    const char *builtinMd[] = {"air.thread_position_in_threadgroup", "air.threadgroup_position_in_grid",
                               "air.threads_per_threadgroup", "air.threadgroups_per_grid"};
    for (unsigned i = 0; i < 4; i++)
        argMd.push_back(MDNode::get(c, {mdi(c, i + 1), mds(c, builtinMd[i]), mds(c, "air.arg_type_name"),
                                        mds(c, "uint3"), mds(c, "air.arg_name"), mds(c, argNames[i + 1])}));
    argMd.push_back(MDNode::get(c, {mdi(c, 5), mds(c, "air.thread_index_in_simdgroup"), mds(c, "air.arg_type_name"),
                                    mds(c, "uint"), mds(c, "air.arg_name"), mds(c, "laneid")}));
    if (dynShared)
    {
        uint64_t align = std::max<uint64_t>(16, dynShared->getAlign().valueOrOne().value());
        argMd.push_back(MDNode::get(
            c, {mdi(c, 6), mds(c, "air.buffer"), mds(c, "air.location_index"), mdi(c, 0), mdi(c, 1),
                mds(c, "air.read_write"), mds(c, "air.address_space"), mdi(c, air::Threadgroup),
                mds(c, "air.arg_type_size"), mdi(c, 1), mds(c, "air.arg_type_align_size"), mdi(c, (uint32_t)align),
                mds(c, "air.arg_type_name"), mds(c, "uchar"), mds(c, "air.arg_name"), mds(c, argNames[6])}));
    }
    if (perCtaArgument)
        argMd.push_back(MDNode::get(
            c, {mdi(c, perCtaArg), mds(c, "air.buffer"), mds(c, "air.location_index"), mdi(c, 1), mdi(c, 1),
                mds(c, "air.read_write"), mds(c, "air.address_space"), mdi(c, air::Device), mds(c, "air.arg_type_size"),
                mdi(c, 4), mds(c, "air.arg_type_align_size"), mdi(c, 4), mds(c, "air.arg_type_name"), mds(c, "uint"),
                mds(c, "air.arg_name"), mds(c, "zluda_percta")}));
    MDNode *kernelMd =
        MDNode::get(c, {ValueAsMetadata::get(w), MDNode::get(c, {}), MDNode::get(c, argMd)});
    m.getOrInsertNamedMetadata("air.kernel")->addOperand(kernelMd);
    return info;
}

void addModuleMetadata(Module &m)
{
    LLVMContext &c = m.getContext();
    for (const char *name : {"llvm.module.flags", "llvm.ident", "opencl.ocl.version"})
        if (NamedMDNode *n = m.getNamedMetadata(name))
            m.eraseNamedMetadata(n);
    m.addModuleFlag(Module::Max, "wchar_size", 4);
    m.addModuleFlag(Module::Max, "frame-pointer", 2);
    m.addModuleFlag(Module::Max, "air.max_device_buffers", 31);
    m.addModuleFlag(Module::Max, "air.max_constant_buffers", 31);
    m.addModuleFlag(Module::Max, "air.max_threadgroup_buffers", 31);
    m.addModuleFlag(Module::Max, "air.max_textures", 128);
    m.addModuleFlag(Module::Max, "air.max_read_write_textures", 8);
    m.addModuleFlag(Module::Max, "air.max_samplers", 16);
    if (metalIeeeF32())
    {
        // (the AIR writer's IEEE binary32 emulation: the module asks for it, every kernel keeps f32 denormals, the
        // .ftz operations being flushed explicitly, flushFtzRegions)
        m.addModuleFlag(Module::Max, "air.ieee-fp32", 1);
        for (Function &f : m)
            if (!f.isDeclaration())
                f.addFnAttr("denormal-fp-math-f32", "ieee,ieee");
    }
    auto *opts = m.getOrInsertNamedMetadata("air.compile_options");
    // (IEEE binary32 through the AIR writer's emulation, metalIeeeF32: denormals kept; the Metal compiler may treat
    // a denormal as zero even where the AIR only moves its bits otherwise)
    opts->addOperand(MDNode::get(c, {mds(c, metalIeeeF32() ? "air.compile.denorms_enable" : "air.compile.denorms_disable")}));
    opts->addOperand(MDNode::get(c, {mds(c, "air.compile.fast_math_disable")}));
    opts->addOperand(MDNode::get(c, {mds(c, "air.compile.framebuffer_fetch_enable")}));
    m.getOrInsertNamedMetadata("air.version")->addOperand(MDNode::get(c, {mdi(c, 2), mdi(c, 6), mdi(c, 0)}));
    m.getOrInsertNamedMetadata("air.language_version")
        ->addOperand(MDNode::get(c, {mds(c, "Metal"), mdi(c, 3), mdi(c, 1), mdi(c, 0)}));
    m.getOrInsertNamedMetadata("llvm.ident")->addOperand(MDNode::get(c, {mds(c, "ZLUDA Metal backend")}));
}

void stripTargetAttributes(Module &m)
{
    for (Function &f : m)
    {
        AttributeList al = f.getAttributes();
        AttrBuilder ab(m.getContext(), al.getFnAttrs());
        for (const Attribute &a : al.getFnAttrs())
            if (a.isStringAttribute() &&
                !((g_portable_air || metalIeeeF32()) && a.getKindAsString().starts_with("denormal-fp-math")) &&
                a.getKindAsString() != "agx-cluster-dims" && a.getKindAsString() != "agx-max-threads-per-threadgroup")
                ab.removeAttribute(a.getKindAsString());
        ab.removeAttribute(Attribute::StrictFP);
        f.setAttributes(al.removeFnAttributes(m.getContext()).addFnAttributes(m.getContext(), ab));
        for (Instruction &i : instructions(f))
            if (auto *cb = dyn_cast<CallBase>(&i))
            {
                AttributeList cal = cb->getAttributes();
                AttrBuilder cab(m.getContext(), cal.getFnAttrs());
                for (const Attribute &a : cal.getFnAttrs())
                    if (a.isStringAttribute())
                        cab.removeAttribute(a.getKindAsString());
                cab.removeAttribute(Attribute::StrictFP);
                cab.removeAttribute(Attribute::NoBuiltin);
                cb->setAttributes(cal.removeFnAttributes(m.getContext()).addFnAttributes(m.getContext(), cab));
            }
        f.setVisibility(GlobalValue::DefaultVisibility);
        f.setUnnamedAddr(GlobalValue::UnnamedAddr::None);
    }
    std::vector<Function *> unused;
    for (Function &f : m)
        if (f.isDeclaration() && f.use_empty())
            unused.push_back(&f);
    for (Function *f : unused)
        f->eraseFromParent();
}


// The translator declares a helper with PTX's types ({i32, i1} for `d|p`, i1 predicates)
// while C++ spells them with its own ({i32, i8} or <2 x i32>, i8 / i1 booleans): calls whose
// type differs from the linked definition are rewritten with element-wise conversions, so
// that the definitions inline.
static Value *adaptValue(IRBuilder<> &b, Value *v, Type *to)
{
    Type *from = v->getType();
    if (from == to)
        return v;
    if (from->isIntegerTy() && to->isIntegerTy())
    {
        if (from->getIntegerBitWidth() == 1)
            return b.CreateZExt(v, to);
        if (to->getIntegerBitWidth() == 1)
            return b.CreateICmpNE(v, ConstantInt::get(from, 0));
        return b.CreateZExtOrTrunc(v, to);
    }
    if (from->isPointerTy() && to->isPointerTy())
        return b.CreateAddrSpaceCast(v, to);
    auto elems = [](Type *t) -> unsigned {
        if (auto *st = dyn_cast<StructType>(t))
            return st->getNumElements();
        if (auto *vt = dyn_cast<FixedVectorType>(t))
            return vt->getNumElements();
        return 0;
    };
    auto elemType = [](Type *t, unsigned i) -> Type * {
        if (auto *st = dyn_cast<StructType>(t))
            return st->getElementType(i);
        return cast<FixedVectorType>(t)->getElementType();
    };
    if (elems(from) && elems(from) == elems(to))
    {
        Value *r = PoisonValue::get(to);
        for (unsigned i = 0; i < elems(from); i++)
        {
            Value *e = from->isStructTy() ? b.CreateExtractValue(v, i) : b.CreateExtractElement(v, (uint64_t)i);
            e = adaptValue(b, e, elemType(to, i));
            r = to->isStructTy() ? b.CreateInsertValue(r, e, i) : b.CreateInsertElement(r, e, (uint64_t)i);
        }
        return r;
    }
    if (from->getPrimitiveSizeInBits() == to->getPrimitiveSizeInBits() && from->getPrimitiveSizeInBits() != 0)
        return b.CreateBitCast(v, to);
    return nullptr;
}

static void adaptHelperCalls(Module &m)
{
    std::vector<CallInst *> calls;
    for (Function &f : m)
        for (Instruction &i : instructions(f))
            if (auto *ci = dyn_cast<CallInst>(&i))
                if (auto *callee = dyn_cast<Function>(ci->getCalledOperand()->stripPointerCasts()))
                    if (!callee->isDeclaration() && ci->getFunctionType() != callee->getFunctionType())
                        calls.push_back(ci);
    for (CallInst *ci : calls)
    {
        auto *callee = cast<Function>(ci->getCalledOperand()->stripPointerCasts());
        FunctionType *ft = callee->getFunctionType();
        if (ft->getNumParams() != ci->arg_size())
            continue;
        IRBuilder<> b(ci);
        std::vector<Value *> args;
        bool ok = true;
        for (unsigned i = 0; i < ci->arg_size() && ok; i++)
        {
            Value *a = adaptValue(b, ci->getArgOperand(i), ft->getParamType(i));
            ok = a != nullptr;
            args.push_back(a);
        }
        if (!ok)
            continue;
        CallInst *nc = b.CreateCall(ft, callee, args);
        if (!ci->getType()->isVoidTy())
        {
            Value *r = ft->getReturnType()->isVoidTy() ? nullptr : adaptValue(b, nc, ci->getType());
            if (!r)
            {
                nc->eraseFromParent();
                continue;
            }
            ci->replaceAllUsesWith(r);
        }
        ci->eraseFromParent();
    }
}


// ---- Floating point modes for portable AIR ----
// ZLUDA expresses PTX's per-instruction rounding (.rz, .rm, .rp) and .ftz as AMDGPU mode
// register writes (llvm.amdgcn.s.setreg of the rounding and denormal fields) around
// constrained intrinsics with dynamic rounding. AGX has no mode register: a forward dataflow
// gives each instruction its mode, the constrained intrinsics get static roundings (the AIR
// target's air-emulate-f64 computes them exactly), every function flushes float denormals,
// as the hardware does, and the float operations that must keep them carry
// !agx.keep-denormals (the AGX backend's IEEE lowering, llvm/docs/AGXUsage.rst).
struct FPMode
{
    int r32 = 0, r16 = 0; // AMDGPU rounding field: 0 nearest, 1 +inf, 2 -inf, 3 zero
    bool ieee32 = true, ieee16 = true;
    bool operator==(const FPMode &o) const
    {
        return r32 == o.r32 && r16 == o.r16 && ieee32 == o.ieee32 && ieee16 == o.ieee16;
    }
};

static const char *roundingName(int r)
{
    switch (r)
    {
    case 1: return "round.upward";
    case 2: return "round.downward";
    case 3: return "round.towardzero";
    default: return "round.tonearest";
    }
}

static bool isF32Op(Instruction &i)
{
    auto f32 = [](Type *t) { return t->getScalarType()->isFloatTy(); };
    if (isa<FCmpInst>(i))
        return f32(i.getOperand(0)->getType());
    if (!f32(i.getType()))
        return false;
    if (i.isBinaryOp() || isa<UnaryOperator>(i))
        return true;
    if (auto *ci = dyn_cast<CallInst>(&i))
        if (Function *f = ci->getCalledFunction())
        {
            if (f->getName().starts_with("air.") || f->getName().starts_with("llvm.minimumnum.") ||
                f->getName().starts_with("llvm.maximumnum."))
                return true; // AIR math (air.sqrt.f32, air.fma.f32, ...), intrinsics LLVM 18 does not know
            switch (f->getIntrinsicID())
            {
            case Intrinsic::fma:
            case Intrinsic::fmuladd:
            case Intrinsic::sqrt:
            case Intrinsic::minnum:
            case Intrinsic::maxnum:
            case Intrinsic::minimum:
            case Intrinsic::maximum:
            case Intrinsic::floor:
            case Intrinsic::ceil:
            case Intrinsic::trunc:
            case Intrinsic::rint:
            case Intrinsic::nearbyint:
            case Intrinsic::round:
            case Intrinsic::roundeven:
            case Intrinsic::canonicalize:
                return true;
            default:
                return isa<ConstrainedFPIntrinsic>(ci);
            }
        }
    return false;
}

// The binary32 arithmetic the hardware flushes in a flush region (flushFtzRegions): add, subtract, multiply, divide,
// fused multiply-add and square root; not negation, absolute value or the other bit operations.
static bool flushesArithmetic(Instruction &i)
{
    if (!i.getType()->getScalarType()->isFloatTy())
        return false;
    if (auto *bo = dyn_cast<BinaryOperator>(&i))
        return (bo->getOpcode() == Instruction::FAdd || bo->getOpcode() == Instruction::FSub ||
                bo->getOpcode() == Instruction::FMul || bo->getOpcode() == Instruction::FDiv) &&
               !PatternMatch::match(bo, PatternMatch::m_FNeg(PatternMatch::m_Value()));
    if (auto *ci = dyn_cast<CallInst>(&i))
        if (Function *f = ci->getCalledFunction())
        {
            StringRef n = f->getName();
            if (n.starts_with("air.fma.") || n.starts_with("air.sqrt."))
                return true;
            switch (f->getIntrinsicID())
            {
            case Intrinsic::fma:
            case Intrinsic::fmuladd:
            case Intrinsic::sqrt:
            case Intrinsic::experimental_constrained_fadd:
            case Intrinsic::experimental_constrained_fsub:
            case Intrinsic::experimental_constrained_fmul:
            case Intrinsic::experimental_constrained_fdiv:
            case Intrinsic::experimental_constrained_fma:
            case Intrinsic::experimental_constrained_sqrt:
                return true;
            default:
                return false;
            }
        }
    return false;
}

// Binary32 operations that cannot meet a subnormal value need no !agx.keep-denormals: on normal operands and
// results (and zeros, infinities, NaNs) the hardware's flushing operations are the IEEE ones, correctly rounded
// (llvm/docs/AGXUsage.rst: fadd, fmul, fma keep the hardware instruction; fdiv and sqrt are correctly rounded on
// flushed operands with a flushed result). FRange bounds |v| over the finite nonzero values v can take (zeros,
// infinities and NaNs are always possible); a value is subnormal-free when lo >= 2^-126. The bounds come from
// constants, integer and half conversions (|v| >= 1, >= 2^-24), square roots (>= 2^-74.5 of any binary32), and
// products, quotients and sums of bounded values: a rounded result keeps a bound that is a binary32 power of two
// (rounding is monotonic), and a nonzero sum or fused multiply-add is a multiple of the operands' smallest ulp
// (> lo 2^-24 for a value >= lo, lo_a lo_b 2^-48 for an exact product).
struct FRange
{
    double lo = 0, hi = INFINITY; // lo > hi: no finite nonzero value
    bool nd() const { return lo >= 0x1p-126; }
};
struct FRangeAnalysis
{
    std::map<const Value *, FRange> memo;
    std::set<const Value *> active;
    // Granularity: every finite value of v is an integer multiple of 2^gran(v) (rounding keeps that: a rounded
    // result is the exact value or a multiple of its own spacing, which is then a multiple of 2^g), so a nonzero
    // value is at least 2^gran. Sums keep the smaller granularity, products add them, conversions from integers
    // give 0 and from half -24: accumulations of products of halves or integers stay subnormal-free through loops.
    // An optimistic fixed point over the function (GRAN_ZERO: no finite nonzero value yet), GRAN_ANY below -149.
    static constexpr int GRAN_ZERO = 1 << 20, GRAN_ANY = -(1 << 20);
    std::map<const Value *, int> gran;
    int granOf(const Value *v) const
    {
        if (auto *c = dyn_cast<ConstantFP>(v))
        {
            if (!c->getType()->isFloatTy())
                return GRAN_ANY;
            const APFloat &x = c->getValueAPF();
            if (x.isZero() || x.isInfinity() || x.isNaN())
                return GRAN_ZERO;
            uint32_t u = (uint32_t)x.bitcastToAPInt().getZExtValue();
            uint32_t e = (u >> 23) & 0xFF, m = u & 0x7FFFFF;
            if (e)
                m |= 0x800000;
            return (e ? (int)e - 150 : -149) + __builtin_ctz(m);
        }
        auto it = gran.find(v);
        return it == gran.end() ? GRAN_ANY : it->second;
    }
    static int addG(int a, int b)
    {
        if (a == GRAN_ZERO || b == GRAN_ZERO)
            return GRAN_ZERO;
        if (a == GRAN_ANY || b == GRAN_ANY)
            return GRAN_ANY;
        return a + b < -149 ? GRAN_ANY : a + b;
    }
    int granStep(const Instruction &i) const
    {
        auto g = [&](unsigned k) { return granOf(i.getOperand(k)); };
        switch (i.getOpcode())
        {
        case Instruction::SIToFP:
        case Instruction::UIToFP:
            return 0;
        case Instruction::FPExt:
            return i.getOperand(0)->getType()->isHalfTy() ? -24 : GRAN_ANY;
        case Instruction::FNeg:
            return g(0);
        case Instruction::Select:
            return std::min(g(1), g(2));
        case Instruction::PHI:
        {
            int r = GRAN_ZERO;
            for (const Use &u : cast<PHINode>(&i)->incoming_values())
                r = std::min(r, granOf(u.get()));
            return r;
        }
        case Instruction::FAdd:
        case Instruction::FSub:
            return std::min(g(0), g(1));
        case Instruction::FMul:
            return addG(g(0), g(1));
        case Instruction::Call:
            if (const Function *f = cast<CallInst>(&i)->getCalledFunction())
                switch (f->getIntrinsicID())
                {
                case Intrinsic::fabs:
                case Intrinsic::copysign:
                    return g(0);
                case Intrinsic::minnum:
                case Intrinsic::maxnum:
                case Intrinsic::minimum:
                case Intrinsic::maximum:
                    return std::min(g(0), g(1));
                case Intrinsic::fma:
                case Intrinsic::fmuladd:
                    return std::min(addG(g(0), g(1)), g(2));
                default:
                    break;
                }
            return GRAN_ANY;
        default:
            return GRAN_ANY;
        }
    }
    explicit FRangeAnalysis(Function &f)
    {
        std::vector<Instruction *> vals;
        for (Instruction &i : instructions(f))
            if (i.getType()->isFloatTy())
            {
                vals.push_back(&i);
                gran[&i] = GRAN_ZERO;
            }
        bool changed = true;
        for (int iter = 0; changed; iter++)
        {
            if (iter > 200)
            {
                gran.clear(); // (no fixed point in reasonable time: nothing is known)
                return;
            }
            changed = false;
            for (Instruction *i : vals)
            {
                int n = std::min(gran[i], granStep(*i));
                if (n < -149)
                    n = GRAN_ANY;
                if (n != gran[i])
                {
                    gran[i] = n;
                    changed = true;
                }
            }
        }
    }
    static double p2floor(double v) // the largest power of two <= v (v > 0), for the monotonic rounding bounds
    {
        if (!(v > 0))
            return 0;
        int e;
        std::frexp(v, &e);
        return std::ldexp(1.0, e - 1);
    }
    static FRange unite(FRange a, FRange b) { return {std::min(a.lo, b.lo), std::max(a.hi, b.hi)}; }
    FRange get(const Value *v, int depth = 0)
    {
        if (auto it = memo.find(v); it != memo.end())
            return it->second;
        FRange unknown;
        if (depth > 24 || active.count(v))
            return unknown;
        active.insert(v);
        FRange r = compute(v, depth + 1);
        active.erase(v);
        int g = granOf(v);
        if (g == GRAN_ZERO)
            r = {INFINITY, 0};
        else if (g != GRAN_ANY && r.lo <= r.hi)
            r.lo = std::max(r.lo, std::ldexp(1.0, g));
        memo[v] = r;
        return r;
    }
    // the bound of a sum of values in a and b (nonzero sums are multiples of the smaller granularity)
    static FRange sum(FRange a, FRange b, double ga, double gb)
    {
        if (a.lo > a.hi)
            return b;
        if (b.lo > b.hi)
            return a;
        return {p2floor(std::min(ga, gb)), a.hi + b.hi};
    }
    FRange compute(const Value *v, int d)
    {
        FRange unknown;
        if (!v->getType()->isFloatTy())
            return unknown;
        if (auto *c = dyn_cast<ConstantFP>(v))
        {
            const APFloat &x = c->getValueAPF();
            if (x.isZero() || x.isInfinity() || x.isNaN())
                return {INFINITY, 0};
            double a = std::fabs(x.convertToFloat());
            return {a, a};
        }
        auto *i = dyn_cast<Instruction>(v);
        if (!i)
            return unknown;
        auto op = [&](unsigned k) { return get(i->getOperand(k), d); };
        switch (i->getOpcode())
        {
        case Instruction::SIToFP:
        case Instruction::UIToFP:
            return {1.0, std::ldexp(1.0, i->getOperand(0)->getType()->getScalarSizeInBits())};
        case Instruction::FPExt:
            if (i->getOperand(0)->getType()->isHalfTy())
                return {0x1p-24, 65504.0};
            return unknown;
        case Instruction::FNeg:
            return op(0);
        case Instruction::Select:
            return unite(op(1), op(2));
        case Instruction::PHI:
        {
            FRange r{INFINITY, 0};
            for (const Use &u : cast<PHINode>(i)->incoming_values())
            {
                // a loop-carried value: the bound must hold for every incoming value (no fixed point is computed:
                // a cycle is unknown)
                r = unite(r, get(u.get(), d));
                if (r.lo == 0)
                    break;
            }
            return r;
        }
        case Instruction::FMul:
        {
            FRange a = op(0), b = op(1);
            if (a.lo > a.hi || b.lo > b.hi)
                return {INFINITY, 0};
            if (a.lo == 0 || b.lo == 0)
                return unknown;
            return {p2floor(a.lo * b.lo), a.hi * b.hi};
        }
        case Instruction::FDiv:
        {
            FRange a = op(0), b = op(1);
            if (a.lo > a.hi || b.lo > b.hi)
                return {INFINITY, 0};
            if (a.lo == 0 || b.lo == 0 || b.hi == INFINITY)
                return unknown;
            return {p2floor(a.lo / b.hi), a.hi / b.lo};
        }
        case Instruction::FAdd:
        case Instruction::FSub:
        {
            FRange a = op(0), b = op(1);
            if (a.lo == 0 || b.lo == 0)
                return unknown;
            return sum(a, b, a.lo * 0x1p-24, b.lo * 0x1p-24);
        }
        case Instruction::Call:
        {
            const Function *f = cast<CallInst>(i)->getCalledFunction();
            if (!f)
                return unknown;
            switch (f->getIntrinsicID())
            {
            case Intrinsic::fabs:
            case Intrinsic::copysign:
                return op(0);
            case Intrinsic::minnum:
            case Intrinsic::maxnum:
            case Intrinsic::minimum:
            case Intrinsic::maximum:
                return unite(op(0), op(1));
            case Intrinsic::sqrt:
            {
                FRange a = op(0);
                if (a.lo > a.hi)
                    return a;
                double lo = a.lo >= 0x1p-149 ? a.lo : 0x1p-149;
                return {p2floor(std::sqrt(lo)), std::sqrt(std::min(a.hi, 0x1p128))};
            }
            case Intrinsic::fma:
            case Intrinsic::fmuladd:
            {
                FRange a = op(0), b = op(1), c = op(2);
                if (a.lo == 0 || b.lo == 0 || c.lo == 0)
                    return unknown;
                FRange p = a.lo > a.hi || b.lo > b.hi ? FRange{INFINITY, 0} : FRange{a.lo * b.lo, a.hi * b.hi};
                return sum(p, c, p.lo * 0x1p-48, c.lo * 0x1p-24);
            }
            default:
                return unknown;
            }
        }
        default:
            return unknown;
        }
    }
    // a constant that a subnormal operand cannot change the rounded sum with (|c| >= 2^-100, rounding to nearest:
    // a subnormal is below half the spacing of binary32 values around c, and sums with normal values are either
    // >= |c| / 2 or multiples of 2^-124)
    static bool bigConstant(const Value *v)
    {
        auto *c = dyn_cast<ConstantFP>(v);
        if (!c || !c->getType()->isFloatTy())
            return false;
        const APFloat &x = c->getValueAPF();
        return x.isInfinity() || x.isNaN() || (!x.isZero() && std::fabs(x.convertToFloat()) >= 0x1p-100);
    }
    // a constant that compares with a subnormal as with zero (normal, infinite or NaN)
    static bool normalConstant(const Value *v)
    {
        auto *c = dyn_cast<ConstantFP>(v);
        if (!c || !c->getType()->isFloatTy())
            return false;
        const APFloat &x = c->getValueAPF();
        return x.isInfinity() || x.isNaN() || (!x.isZero() && !x.isDenormal());
    }
    // the operation (rounding to nearest) gives the IEEE result in every denormal mode
    bool subnormalFree(Instruction &i)
    {
        auto nd = [&](const Value *v) { return get(v).nd(); };
        if (auto *fc = dyn_cast<FCmpInst>(&i))
        {
            const Value *a = fc->getOperand(0), *b = fc->getOperand(1);
            return (nd(a) && nd(b)) || normalConstant(a) || normalConstant(b);
        }
        switch (i.getOpcode())
        {
        case Instruction::FAdd:
        case Instruction::FSub:
            if (bigConstant(i.getOperand(0)) || bigConstant(i.getOperand(1)))
                return true;
            [[fallthrough]];
        case Instruction::FMul:
        case Instruction::FDiv:
            return nd(i.getOperand(0)) && nd(i.getOperand(1)) && nd(&i);
        default:
            break;
        }
        if (auto *ci = dyn_cast<CallInst>(&i))
            if (const Function *f = ci->getCalledFunction())
                switch (f->getIntrinsicID())
                {
                case Intrinsic::sqrt:
                    return nd(ci->getArgOperand(0)); // the root of a normal value is normal
                case Intrinsic::fma:
                case Intrinsic::fmuladd:
                    return nd(ci->getArgOperand(0)) && nd(ci->getArgOperand(1)) && nd(ci->getArgOperand(2)) && nd(&i);
                default:
                    break;
                }
        return false;
    }
};

static bool resolveFPModes(Function &f)
{
    if (f.isDeclaration())
        return true;
    LLVMContext &c = f.getContext();
    FPMode entry;
    if (Attribute a = f.getFnAttribute("zluda-denormal-entry-f32"); a.isValid())
    {
        // (explicitFtzIdentities: the entry mode, kept while the function folded no subnormals)
        f.addFnAttr("denormal-fp-math-f32", a.getValueAsString());
        f.removeFnAttr("zluda-denormal-entry-f32");
    }
    if (Attribute a = f.getFnAttribute("denormal-fp-math-f32"); a.isValid())
        entry.ieee32 = a.getValueAsString().starts_with("ieee");
    if (Attribute a = f.getFnAttribute("denormal-fp-math"); a.isValid())
        entry.ieee16 = a.getValueAsString().starts_with("ieee") || a.getValueAsString().starts_with("dynamic");
    std::map<BasicBlock *, FPMode> in;
    std::vector<BasicBlock *> work{&f.getEntryBlock()};
    in[&f.getEntryBlock()] = entry;
    MDNode *keep = MDNode::get(c, {});
    std::set<BasicBlock *> done;
    std::vector<std::pair<Instruction *, Value *>> pendingErase;
    FRangeAnalysis ranges(f);
    static const bool noRange = getenv("ZLUDA_AGX_NO_FRANGE") != nullptr; // (every IEEE operation tagged)
    while (!work.empty())
    {
        BasicBlock *bb = work.back();
        work.pop_back();
        if (!done.insert(bb).second)
            continue;
        FPMode m = in[bb];
        for (Instruction &i : *bb)
        {
            if (auto *ci = dyn_cast<CallInst>(&i))
            {
                Function *callee = ci->getCalledFunction();
                if (callee && callee->getName() == "llvm.amdgcn.s.setreg")
                {
                    auto *hw = dyn_cast<ConstantInt>(ci->getArgOperand(0));
                    auto *v = dyn_cast<ConstantInt>(ci->getArgOperand(1));
                    if (hw && v)
                    {
                        uint64_t val = v->getZExtValue();
                        if (hw->getZExtValue() == 6145) // rounding field
                        {
                            m.r32 = val & 3;
                            m.r16 = (val >> 2) & 3;
                        }
                        else if (hw->getZExtValue() == 6401) // denormal field
                        {
                            m.ieee32 = (val & 3) != 0;
                            m.ieee16 = ((val >> 2) & 3) != 0;
                        }
                    }
                    continue;
                }
                if (auto *cfp = dyn_cast<ConstrainedFPIntrinsic>(ci))
                {
                    auto rm = cfp->getRoundingMode();
                    if (rm && *rm == RoundingMode::Dynamic)
                    {
                        Type *t = cfp->getType()->getScalarType();
                        if (cfp->getIntrinsicID() == Intrinsic::experimental_constrained_fcmp ||
                            cfp->getIntrinsicID() == Intrinsic::experimental_constrained_fcmps)
                            t = cfp->getArgOperand(0)->getType()->getScalarType();
                        int r = t->isFloatTy() ? m.r32 : m.r16;
                        unsigned idx = cfp->arg_size() - 2; // rounding, then exception behaviour
                        ci->setArgOperand(idx, MetadataAsValue::get(c, MDString::get(c, roundingName(r))));
                    }
                }
            }
            // (ZLUDA_AGX_FTZ_ALL: a measurement aid, not PTX: every float operation flushes)
            // (floating point mode fast-ftz: the hardware's flushing operations)
            if (m.ieee32 && isF32Op(i) && !g_fp_ftz && !getenv("ZLUDA_AGX_FTZ_ALL") &&
                !(m.r32 == 0 && !noRange && ranges.subnormalFree(i)) && !i.hasMetadata("zluda.flush.ok"))
                i.setMetadata("agx.keep-denormals", keep);
            // (the AIR writer's route, strict: no hardware flush to rely on, flushFtzRegions flushes explicitly)
            if (!m.ieee32 && g_keep_directed && !g_portable_air && !g_fp_ftz && flushesArithmetic(i) &&
                !i.hasMetadata("agx.keep-denormals"))
                i.setMetadata("zluda.ftz", MDNode::get(c, {}));
            i.setMetadata("zluda.flush.ok", nullptr);
            // plain operations in a directed-rounding region (the helper library's) round in it too
            if (auto *bo = dyn_cast<BinaryOperator>(&i))
            {
                Type *t = bo->getType()->getScalarType();
                int r = t->isFloatTy() ? m.r32 : m.r16;
                Intrinsic::ID cid = Intrinsic::not_intrinsic;
                switch (bo->getOpcode())
                {
                case Instruction::FAdd: cid = Intrinsic::experimental_constrained_fadd; break;
                case Instruction::FSub: cid = Intrinsic::experimental_constrained_fsub; break;
                case Instruction::FMul: cid = Intrinsic::experimental_constrained_fmul; break;
                case Instruction::FDiv: cid = Intrinsic::experimental_constrained_fdiv; break;
                default: break;
                }
                if (r != 0 && cid != Intrinsic::not_intrinsic && t->isFloatingPointTy() && !bo->getType()->isVectorTy())
                {
                    IRBuilder<> b(bo);
                    Function *cf = Intrinsic::getDeclaration(f.getParent(), cid, {bo->getType()});
                    Value *nv = b.CreateCall(cf, {bo->getOperand(0), bo->getOperand(1),
                                                  MetadataAsValue::get(c, MDString::get(c, roundingName(r))),
                                                  MetadataAsValue::get(c, MDString::get(c, "fpexcept.ignore"))});
                    if (MDNode *md = bo->getMetadata("agx.keep-denormals"))
                        cast<Instruction>(nv)->setMetadata("agx.keep-denormals", md);
                    if (MDNode *md = bo->getMetadata("zluda.ftz"))
                        cast<Instruction>(nv)->setMetadata("zluda.ftz", md);
                    pendingErase.push_back({bo, nv});
                }
            }
            // and so do square roots and fused multiply-adds, which ZLUDA emits as the plain intrinsics where the
            // instruction's rounding is the region's (sqrt.rz.f64 in a kernel whose mode is rz was rounded to
            // nearest)
            if (auto *ci = dyn_cast<CallInst>(&i); ci && !isa<ConstrainedFPIntrinsic>(ci))
            {
                Intrinsic::ID id = ci->getIntrinsicID(), cid = Intrinsic::not_intrinsic;
                if (id == Intrinsic::sqrt)
                    cid = Intrinsic::experimental_constrained_sqrt;
                else if (id == Intrinsic::fma || id == Intrinsic::fmuladd)
                    cid = Intrinsic::experimental_constrained_fma;
                Type *t = ci->getType()->getScalarType();
                int r = t->isFloatTy() ? m.r32 : m.r16;
                if (r != 0 && cid != Intrinsic::not_intrinsic && t->isFloatingPointTy() && !ci->getType()->isVectorTy())
                {
                    IRBuilder<> b(ci);
                    Function *cf = Intrinsic::getDeclaration(f.getParent(), cid, {ci->getType()});
                    SmallVector<Value *, 5> args(ci->args());
                    args.push_back(MetadataAsValue::get(c, MDString::get(c, roundingName(r))));
                    args.push_back(MetadataAsValue::get(c, MDString::get(c, "fpexcept.ignore")));
                    Value *nv = b.CreateCall(cf, args);
                    if (MDNode *md = ci->getMetadata("agx.keep-denormals"))
                        cast<Instruction>(nv)->setMetadata("agx.keep-denormals", md);
                    if (MDNode *md = ci->getMetadata("zluda.ftz"))
                        cast<Instruction>(nv)->setMetadata("zluda.ftz", md);
                    pendingErase.push_back({ci, nv});
                }
            }
        }
        for (BasicBlock *s : successors(bb))
            if (!in.count(s))
            {
                in[s] = m;
                work.push_back(s);
            }
    }
    for (auto &[old, nv] : pendingErase)
    {
        old->replaceAllUsesWith(nv);
        old->eraseFromParent();
    }
    return entry.ieee32;
}

// Fast floating point mode: the .approx transcendentals of the library (the formal model's definitions, in
// software) become short float evaluations: the hardware's approximations (air.fast_<fn>, agx-lower-air: the
// LLVM intrinsic with afn), tanh by tanhF: sin, cos, tanh, ex2, lg2, rsqrt and sqrt .approx (as ZLUDA's own lowering
// of these did before the model's definitions were). Half precision forms are computed in float and rounded to
// nearest. Division and the non-.approx square root stay correctly rounded (a reciprocal-based division is wrong by
// far more than a few ulp for divisors beyond 2^126), as does div.approx (whose range behavior PTX defines). Control
// words as in ptx_parser/src/helper_table/float.rs: bits 4-7 type (1 f32, 2 f16, 3 bf16), 8 packed, 12 .ftz;
// fsincos_f32 bit 0 cos; fdivsqrt_f32 bits 0-1 the operation (1 sqrt), 20 .approx.
static void fastFPHelpers(Module &m)
{
    LLVMContext &c = m.getContext();
    Type *f32 = Type::getFloatTy(c), *i32 = Type::getInt32Ty(c), *i16 = Type::getInt16Ty(c);
    auto fast = [&](IRBuilder<> &b, StringRef fn, Value *x) -> Value * {
        FunctionCallee callee = m.getOrInsertFunction(("air.fast_" + fn + ".f32").str(), FunctionType::get(f32, {f32}, false));
        if (auto *d = dyn_cast<Function>(callee.getCallee()))
        {
            d->setDoesNotAccessMemory();
            d->setDoesNotThrow();
            d->addFnAttr(Attribute::WillReturn);
        }
        return b.CreateCall(callee, {x});
    };
    // tanh x within ~2 ulp: |x| < 0.6 x + x^3 q(x^2) (degree-4 least-squares fit, 0.9 ulp in float), else
    // 1 - 2 / (2^(2x log2 e) + 1) (1.5 ulp, and the hardware's exp2 and reciprocal), +-1 from |x| >= 9; sign
    // restored (tanh is odd), NaN propagated
    //
    // Subnormals: only the last fma of x + x^3 q(x^2) keeps them (!agx.keep-denormals, which tests its operand x).
    // Where x is normal, a flush anywhere in x^2, q's Horner steps or x^3 changes x^3 q by at most 2^-126 |x|,
    // far below half an ulp of x, so the sum rounds the same; and where |x| < 0.6 is selected, q's steps are
    // at least 0.018 in magnitude, never subnormal. (Their tests were most of gelu's fast mode overhead.)
    MDNode *flushOk = MDNode::get(c, {});
    auto tanhF = [&](IRBuilder<> &b, Value *x) -> Value * {
        auto k = [&](double v) { return ConstantFP::get(f32, v); };
        auto ok = [&](Value *v) {
            if (auto *i = dyn_cast<Instruction>(v))
                i->setMetadata("zluda.flush.ok", flushOk);
            return v;
        };
        Value *ax = b.CreateUnaryIntrinsic(Intrinsic::fabs, x);
        Value *z = ok(b.CreateFMul(x, x));
        Value *p = k(-0.006339305080473423);
        for (double cf : {0.02116510644555092, -0.05388752743601799, 0.1333303451538086, -0.3333333134651184})
            p = ok(b.CreateIntrinsic(Intrinsic::fma, {f32}, {p, z, k(cf)}));
        Value *small = b.CreateIntrinsic(Intrinsic::fma, {f32}, {ok(b.CreateFMul(x, z)), p, x});
        // 1 - 2 / (e + 1): e >= 1, so only q can be subnormal, where |x| >= 44 and 1 is selected; and a subnormal
        // |x| scaled flushes to an exp2 of 0, which is 1 as before
        Value *e = ok(fast(b, "exp2", ok(b.CreateFMul(ax, k(2.0 * 1.4426950408889634)))));
        Value *q = ok(b.CreateFDiv(k(2.0), ok(b.CreateFAdd(e, k(1.0)))));
        FastMathFlags fmf;
        fmf.setApproxFunc();
        fmf.setAllowReciprocal();
        cast<Instruction>(q)->setFastMathFlags(fmf);
        Value *big = b.CreateSelect(b.CreateFCmpOGE(ax, k(9.0)), k(1.0), ok(b.CreateFSub(k(1.0), q)));
        big = b.CreateIntrinsic(Intrinsic::copysign, {f32}, {big, x});
        Value *r = b.CreateSelect(b.CreateFCmpOLT(ax, k(0.6)), small, big);
        return b.CreateSelect(b.CreateFCmpUNO(x, x), x, r);
    };
    auto fn1 = [&](IRBuilder<> &b, StringRef fn, Value *x) -> Value * {
        return fn == "tanh" ? tanhF(b, x) : fast(b, fn, x);
    };
    // a 16-bit lane (bits in the low half of an i32) as float, and back (nearest even; NaN canonical)
    auto toF = [&](IRBuilder<> &b, Value *lane, unsigned t) -> Value * {
        Value *h = b.CreateTrunc(lane, i16);
        if (t == 2)
            return b.CreateFPExt(b.CreateBitCast(h, Type::getHalfTy(c)), f32);
        return b.CreateBitCast(b.CreateShl(b.CreateZExt(h, i32), 16), f32);
    };
    auto fromF = [&](IRBuilder<> &b, Value *v, unsigned t) -> Value * {
        if (t == 2)
            return b.CreateZExt(b.CreateBitCast(b.CreateFPTrunc(v, Type::getHalfTy(c)), i16), i32);
        Value *u = b.CreateBitCast(v, i32);
        Value *odd = b.CreateAnd(b.CreateLShr(u, 16), 1);
        Value *r = b.CreateLShr(b.CreateAdd(u, b.CreateAdd(b.getInt32(0x7FFF), odd)), 16);
        return b.CreateSelect(b.CreateFCmpUNO(v, v), b.getInt32(0x7FFF), r);
    };
    // fsincos2_f32 (sin and cos of one operand, ptx/src/pass/fuse_sincos.rs) back to its two fsincos_f32
    // calls, approximated below like the others
    if (Function *one = m.getFunction("__zluda_ptx_impl_fsincos_f32"))
    {
        std::vector<CallInst *> pairs;
        for (Function &f : m)
            for (Instruction &i : instructions(f))
                if (auto *ci = dyn_cast<CallInst>(&i))
                    if (auto *callee = dyn_cast<Function>(ci->getCalledOperand()->stripPointerCasts()))
                        if (callee->getName() == "__zluda_ptx_impl_fsincos2_f32" && ci->arg_size() == 2)
                            pairs.push_back(ci);
        for (CallInst *ci : pairs)
        {
            IRBuilder<> b(ci);
            Value *a = ci->getArgOperand(0), *k = ci->getArgOperand(1);
            Value *sv = b.CreateCall(one, {a, b.CreateAnd(k, ConstantInt::get(k->getType(), ~1ull))});
            Value *cv = b.CreateCall(one, {a, b.CreateOr(k, ConstantInt::get(k->getType(), 1))});
            Value *v = b.CreateInsertElement(PoisonValue::get(ci->getType()), sv, uint64_t(0));
            v = b.CreateInsertElement(v, cv, uint64_t(1));
            ci->replaceAllUsesWith(v);
            ci->eraseFromParent();
        }
    }
    std::vector<CallInst *> calls;
    for (Function &f : m)
        for (Instruction &i : instructions(f))
            if (auto *ci = dyn_cast<CallInst>(&i))
                if (auto *callee = dyn_cast<Function>(ci->getCalledOperand()->stripPointerCasts()))
                    if (callee->getName().starts_with("__zluda_ptx_impl_"))
                        calls.push_back(ci);
    for (CallInst *ci : calls)
    {
        StringRef n = cast<Function>(ci->getCalledOperand()->stripPointerCasts())->getName().drop_front(strlen("__zluda_ptx_impl_"));
        auto ctrlAt = [&](unsigned k) -> int64_t {
            auto *k_ = k < ci->arg_size() ? dyn_cast<ConstantInt>(ci->getArgOperand(k)) : nullptr;
            return k_ ? (int64_t)k_->getZExtValue() : -1;
        };
        IRBuilder<> b(ci);
        Value *r = nullptr;
        Type *rt = ci->getType();
        if (!rt->isIntegerTy())
            continue;
        // binary32 forms (.ftz: the operand and the result flushed)
        auto fast32 = [&](StringRef fn, unsigned ctrlArg = 1) {
            bool ftz = ctrlAt(ctrlArg) & 4096;
            auto flush = [&](Value *u) -> Value * {
                if (!ftz)
                    return u;
                Value *sub = b.CreateICmpEQ(b.CreateAnd(u, b.getInt32(0x7F800000)), b.getInt32(0));
                return b.CreateSelect(sub, b.CreateAnd(u, b.getInt32(0x80000000u)), u);
            };
            Value *x = b.CreateBitCast(flush(ci->getArgOperand(0)), f32);
            Value *v = fast(b, fn, x);
            // without .ftz the operation keeps subnormal operands and results whatever the kernel's mode (ZLUDA
            // gives a kernel whose float instructions are all helper calls the flushing mode)
            if (!ftz && g_portable_air && !g_fp_ftz)
                if (auto *vi = dyn_cast<Instruction>(v))
                    vi->setMetadata("agx.keep-denormals", MDNode::get(c, {}));
            return flush(b.CreateBitCast(v, i32));
        };
        if (n == "fsincos_f32" && ctrlAt(1) >= 0)
            r = fast32(ctrlAt(1) & 1 ? "cos" : "sin");
        else if (n == "frsqrt_f32" && ctrlAt(1) >= 0)
            r = fast32("rsqrt");
        else if (n == "fex2_f32" && ctrlAt(1) >= 0)
            r = fast32("exp2");
        else if (n == "flg2_f32" && ctrlAt(1) >= 0)
            r = fast32("log2");
        else if (n == "fdivsqrt_f32" && ctrlAt(2) >= 0 && (ctrlAt(2) & (1 << 20)) && (ctrlAt(2) & 3) == 1)
            r = fast32("sqrt", 2); // sqrt.approx
        else if ((n == "ftanh_32" || n == "ftanh_16" || n == "fex2h_32" || n == "fex2h_16") && ctrlAt(1) >= 0)
        {
            int64_t ctrl = ctrlAt(1);
            unsigned t = (ctrl >> 4) & 15;
            bool pk = ctrl & 256;
            StringRef fn = n.starts_with("ftanh") ? "tanh" : "exp2";
            Value *a = b.CreateZExtOrTrunc(ci->getArgOperand(0), i32);
            if (t == 1 && !pk)
                r = b.CreateBitCast(fn1(b, fn, b.CreateBitCast(a, f32)), i32);
            else if (t == 2 || t == 3)
            {
                r = fromF(b, fn1(b, fn, toF(b, a, t)), t);
                if (pk)
                    r = b.CreateOr(r, b.CreateShl(fromF(b, fn1(b, fn, toF(b, b.CreateLShr(a, 16), t)), t), 16));
            }
            if (r)
                r = b.CreateZExtOrTrunc(r, rt);
        }
        if (!r)
            continue;
        ci->replaceAllUsesWith(r);
        ci->eraseFromParent();
    }
}

// The binary32 operations of flush regions (.ftz, marked zluda.ftz by resolveFPModes on the AIR writer's route): operands and result flushed to sign-preserving zero explicitly, since that route's AIR keeps no
// denormal tags for a backend to act on.
static void flushFtzRegions(Module &m)
{
    unsigned kind = m.getContext().getMDKindID("zluda.ftz");
    std::vector<Instruction *> work;
    for (Function &f : m)
        for (Instruction &i : instructions(f))
            if (i.getMetadata(kind))
                work.push_back(&i);
    auto isF32 = [](Type *t) { return t->getScalarType()->isFloatTy(); };
    for (Instruction *i : work)
    {
        i->setMetadata(kind, nullptr);
        IRBuilder<> b(i);
        auto ftz = [&](Value *x) -> Value * {
            Type *t = x->getType();
            Value *tiny = b.CreateFCmpOLT(b.CreateUnaryIntrinsic(Intrinsic::fabs, x), ConstantFP::get(t, 0x1p-126));
            return b.CreateSelect(tiny, b.CreateBinaryIntrinsic(Intrinsic::copysign, ConstantFP::get(t, 0.0), x), x);
        };
        auto *ci = dyn_cast<CallInst>(i);
        unsigned n = ci ? ci->arg_size() : i->getNumOperands();
        for (unsigned k = 0; k < n; k++)
        {
            Value *x = i->getOperand(k);
            if (isF32(x->getType()) && !isa<Constant>(x))
                i->setOperand(k, ftz(x));
        }
        if (isF32(i->getType()) && !i->use_empty())
        {
            b.SetInsertPoint(i->getNextNode());
            Value *ph = UndefValue::get(i->getType());
            Value *r = ftz(ph);
            i->replaceAllUsesWith(r);
            // the flush reads i itself (its uses were all moved to r)
            auto *sel = cast<SelectInst>(r);
            auto *cs = cast<Instruction>(sel->getTrueValue());  // copysign(0, ph)
            auto *cmp = cast<Instruction>(sel->getCondition()); // fabs(ph) < min
            auto *fa = cast<Instruction>(cmp->getOperand(0));
            for (Instruction *u : {(Instruction *)sel, cs, fa})
                u->replaceUsesOfWith(ph, i);
        }
    }
}

// Strict mode through the AIR writer: Metal's binary32 NaN results are its own quiet NaN (0x7fc00000), PTX's are the
// canonical 0x7fffffff (the AGX backend's +canonical-nan, the Linux shim's canonicalNaNs). Every binary32 operation
// that can produce a NaN gets it, but not the ones that only move bits (negation, fabs, copysign, selects, shuffles,
// loads) and not binary16 arithmetic computed in binary32 (its NaN is the 16-bit operation's, on truncation).
static void canonicalNaNsMetal(Module &m)
{
    auto movesBits = [](StringRef n) {
        for (const char *k : {"simd", "quad", "shuffle", "broadcast", "fabs", "copysign", "atomic", "load", "read",
                              "sample", "select", "ssa.copy", "bitcast", "as_type", "neg", "__zluda"})
            if (n.contains(k))
                return true;
        return false;
    };
    std::vector<Instruction *> work;
    for (Function &f : m)
        for (Instruction &i : instructions(f))
        {
            Type *st = i.getType()->getScalarType();
            if (!st->isFloatTy() && !st->isDoubleTy())
                continue;
            if (PatternMatch::match(&i, PatternMatch::m_FNeg(PatternMatch::m_Value())))
                continue;
            // (a directed rounding's call already gives PTX's NaN, lowerConstrained)
            if (isa<ConstrainedFPIntrinsic>(i))
                continue;
            if (st->isFloatTy() && !i.use_empty() && all_of(i.users(), [](User *u) {
                    auto *t = dyn_cast<FPTruncInst>(u);
                    return t && t->getType()->getScalarType()->getPrimitiveSizeInBits() == 16;
                }))
                continue;
            if (isa<BinaryOperator>(i) || (st->isFloatTy() && isa<FPTruncInst>(i)))
                work.push_back(&i);
            else if (auto *ci = dyn_cast<CallInst>(&i))
                if (Function *callee = ci->getCalledFunction(); callee && !movesBits(callee->getName()))
                    work.push_back(&i);
        }
    for (Instruction *i : work)
    {
        IRBuilder<> b(i->getNextNode());
        Type *t = i->getType();
        bool wide = t->getScalarType()->isDoubleTy();
        Constant *canon = wide ? ConstantFP::get(t, APFloat(APFloat::IEEEdouble(), APInt::getSignedMaxValue(64)))
                               : ConstantFP::get(t, APFloat(APFloat::IEEEsingle(), APInt(32, 0x7fffffff)));
        std::vector<Use *> uses;
        for (Use &u : i->uses())
            uses.push_back(&u);
        // (binary64 keeps a NaN operand's payload, quieted: the first NaN operand's)
        Value *nan = canon;
        if (wide && !t->isVectorTy())
        {
            unsigned n = isa<CallInst>(i) ? cast<CallInst>(i)->arg_size() : i->getNumOperands();
            for (int k = int(n) - 1; k >= 0; k--)
            {
                Value *o = i->getOperand(k);
                if (o->getType() != t)
                    continue;
                Value *q = b.CreateBitCast(b.CreateOr(b.CreateBitCast(o, b.getInt64Ty()), b.getInt64(1ull << 51)), t);
                nan = b.CreateSelect(b.CreateFCmpUNO(o, o), q, nan);
            }
        }
        Value *r = b.CreateSelect(b.CreateFCmpUNO(i, i), nan, i);
        for (Use *u : uses)
            u->set(r);
    }
}

static void portableFPModes(Module &m)
{
    for (Function &f : m)
    {
        // the function's entry mode (LLVM folds constants by it; IEEE operations are tagged, and
        // the untagged ones of .ftz regions are the hardware's flushing ones)
        bool ieee = resolveFPModes(f) && !g_fp_ftz;
        f.addFnAttr("denormal-fp-math-f32", ieee ? "ieee,ieee" : "preserve-sign,preserve-sign");

        f.removeFnAttr(Attribute::StrictFP);
        for (Instruction &i : instructions(f))
            if (auto *cb = dyn_cast<CallBase>(&i))
                cb->removeFnAttr(Attribute::StrictFP);
    }
}

static bool usedIn(const Value *v, const Function *f, int depth = 0)
{
    for (const User *u : v->users())
    {
        if (auto *i = dyn_cast<Instruction>(u))
        {
            if (i->getFunction() == f)
                return true;
        }
        else if (isa<Constant>(u) && depth < 8 && usedIn(u, f, depth + 1))
            return true;
    }
    return false;
}

// A threadgroup address computed from an integer of unknown provenance (the shared memory matrix
// descriptors of wgmma / tcgen05, a constant address) may point into any threadgroup variable. LLVM
// only lets such a pointer alias variables whose address is exposed, so the kernel exposes those
// it uses (a volatile store of the address), or their stores would be dead.
static void exposeThreadgroupGlobals(Module &m)
{
    // the sink is a private slot of the kernel: a threadgroup one would take 4 bytes of the 32 KiB a kernel's own
    // .shared variables may fill
    for (Function &f : m)
    {
        if (f.isDeclaration() || f.getCallingConv() != CallingConv::AMDGPU_KERNEL)
            continue;
        bool unknown = false;
        for (Instruction &i : instructions(f))
            if (auto *p = dyn_cast<IntToPtrInst>(&i); p && p->getType()->getPointerAddressSpace() == amd::Shared)
                unknown = true;
        if (!unknown)
            continue;
        IRBuilder<> b(&*f.getEntryBlock().getFirstInsertionPt());
        AllocaInst *sink = nullptr;
        for (GlobalVariable &gv : m.globals())
        {
            if (gv.getAddressSpace() != amd::Shared || !usedIn(&gv, &f))
                continue;
            if (auto *at = dyn_cast<ArrayType>(gv.getValueType()); at && at->getNumElements() == 0)
                continue;
            if (!sink)
                sink = b.CreateAlloca(b.getInt32Ty(), amd::Private, nullptr, "zluda_tg_expose");
            b.CreateStore(b.CreatePtrToInt(&gv, b.getInt32Ty()), sink, true);
        }
    }
}

// Helpers that need IEEE binary32 operations whatever the kernel's denormal mode call
// __zluda_ieee_{fadd,fsub,fmul,fdiv,sqrt,fma}_f32 (declared in zluda_ptx_metal_impl.cpp): the LLVM
// operation, tagged !agx.keep-denormals for llvm-air2agx (subnormals kept, correctly rounded).
static void lowerIEEEHelperCalls(Module &m)
{
    LLVMContext &c = m.getContext();
    MDNode *keep = MDNode::get(c, {});
    std::vector<CallInst *> calls;
    for (Function &f : m)
        if (f.isDeclaration() && f.getName().starts_with("__zluda_ieee_"))
            for (User *u : f.users())
                if (auto *ci = dyn_cast<CallInst>(u))
                    calls.push_back(ci);
    for (CallInst *ci : calls)
    {
        StringRef n = ci->getCalledFunction()->getName().drop_front(strlen("__zluda_ieee_"));
        IRBuilder<> b(ci);
        Value *a0 = ci->getArgOperand(0);
        Value *r = nullptr;
        if (n == "fadd_f32")
            r = b.CreateFAdd(a0, ci->getArgOperand(1));
        else if (n == "fsub_f32")
            r = b.CreateFSub(a0, ci->getArgOperand(1));
        else if (n == "fmul_f32")
            r = b.CreateFMul(a0, ci->getArgOperand(1));
        else if (n == "fdiv_f32")
            r = b.CreateFDiv(a0, ci->getArgOperand(1));
        else if (n == "sqrt_f32")
            r = b.CreateUnaryIntrinsic(Intrinsic::sqrt, a0);
        else if (n == "fma_f32")
            r = b.CreateIntrinsic(Intrinsic::fma, {a0->getType()}, {a0, ci->getArgOperand(1), ci->getArgOperand(2)});
        else
            fail("unknown IEEE helper operation " + n.str());
        // (on the AIR writer's route the tag only keeps resolveFPModes from flushing it, and is dropped after)
        if ((g_portable_air || g_keep_directed) && !g_fp_ftz)
            if (auto *ri = dyn_cast<Instruction>(r))
                ri->setMetadata("agx.keep-denormals", keep);
        ci->replaceAllUsesWith(r);
        ci->eraseFromParent();
    }
}

// __zluda_nd_{fadd,fsub,fmul,fdiv,fma,sqrt}_f32 (zluda_ptx_metal_impl.cpp): binary32 operations of the helper library
// whose operands and results are never subnormal, so that the hardware's flushing operation is the IEEE one. They
// become the plain LLVM operation after the floating point modes are resolved: rounding to nearest, without
// !agx.keep-denormals.
// ZLUDA_ND_RECIP=0: __zluda_nd_fdiv_f32(1, d) as the backend's general correctly rounded division
// (and __zluda_nd_fdivq_f32 too)
static const bool g_nd_recip = [] {
    const char *v = getenv("ZLUDA_ND_RECIP");
    return !v || strcmp(v, "0") != 0;
}();
static void lowerNoDenormalHelperCalls(Module &m)
{
    std::vector<CallInst *> calls;
    for (Function &f : m)
        if (f.isDeclaration() && f.getName().starts_with("__zluda_nd_"))
            for (User *u : f.users())
                if (auto *ci = dyn_cast<CallInst>(u))
                    calls.push_back(ci);
    for (CallInst *ci : calls)
    {
        StringRef n = ci->getCalledFunction()->getName().drop_front(strlen("__zluda_nd_"));
        IRBuilder<> b(ci);
        Value *a0 = ci->getArgOperand(0);
        Value *r = nullptr;
        if (n == "fadd_f32")
            r = b.CreateFAdd(a0, ci->getArgOperand(1));
        else if (n == "fsub_f32")
            r = b.CreateFSub(a0, ci->getArgOperand(1));
        else if (n == "fmul_f32")
            r = b.CreateFMul(a0, ci->getArgOperand(1));
        else if (n == "fdiv_f32" && g_nd_recip && isa<ConstantFP>(a0) && cast<ConstantFP>(a0)->isExactlyValue(1.0))
        {
            // 1 / d with d and 1 / d never subnormal: y0 = rcp(d) (an afn division: agx-lower-air's llvm.agx.rcp),
            // then the Newton step y = y0 + y0 (1 - d y0). The backend's correctly rounded division takes the same
            // step on d's mantissa scaled to [2, 4) and scales the result back; rcp's result scales exactly with its
            // operand's exponent (both normal), so the two agree. For d = +-0 or +-inf the step is a NaN (0 * inf)
            // and y0 is the quotient; a NaN d gives a NaN either way.
            Value *d = ci->getArgOperand(1);
            Type *f = a0->getType();
            Value *y0 = b.CreateFDiv(ConstantFP::get(f, 1.0), d);
            if (auto *yi = dyn_cast<Instruction>(y0))
                yi->setHasApproxFunc(true);
            Value *e = b.CreateIntrinsic(Intrinsic::fma, {f}, {b.CreateFNeg(d), y0, ConstantFP::get(f, 1.0)});
            Value *y = b.CreateIntrinsic(Intrinsic::fma, {f}, {e, y0, y0});
            r = b.CreateSelect(b.CreateFCmpUNO(y, y), y0, y);
        }
        else if (n == "fdivq_f32" && g_nd_recip)
        {
            // a / b with |a|, |b| in [2^-100, 2^100]: the correctly rounded reciprocal y as above, q0 = a y,
            // q = q0 + (a - b q0) y (Markstein: y the rounded 1 / b, q0 within an ulp, the remainder exact). The
            // backend's division takes the same steps on the significands (a in [1, 2), b in [2, 4)) and scales the
            // quotient back; here every intermediate, the remainder (about 2^-24 |a|) included, is a normal float,
            // so the steps scale exactly and the two agree, without the scaling, zero, infinity and NaN cases.
            Value *d = ci->getArgOperand(1);
            Type *f = a0->getType();
            Value *nd = b.CreateFNeg(d);
            Value *y0 = b.CreateFDiv(ConstantFP::get(f, 1.0), d);
            if (auto *yi = dyn_cast<Instruction>(y0))
                yi->setHasApproxFunc(true);
            Value *e = b.CreateIntrinsic(Intrinsic::fma, {f}, {nd, y0, ConstantFP::get(f, 1.0)});
            Value *y = b.CreateIntrinsic(Intrinsic::fma, {f}, {e, y0, y0});
            Value *q0 = b.CreateFMul(a0, y);
            Value *rr = b.CreateIntrinsic(Intrinsic::fma, {f}, {nd, q0, a0});
            r = b.CreateIntrinsic(Intrinsic::fma, {f}, {rr, y, q0});
        }
        else if (n == "fdiv_f32" || n == "fdivq_f32")
            r = b.CreateFDiv(a0, ci->getArgOperand(1));
        else if (n == "fma_f32")
            r = b.CreateIntrinsic(Intrinsic::fma, {a0->getType()}, {a0, ci->getArgOperand(1), ci->getArgOperand(2)});
        else if (n == "sqrt_f32")
            r = b.CreateUnaryIntrinsic(Intrinsic::sqrt, a0);
        else
            fail("unknown no-denormal helper operation " + n.str());
        ci->replaceAllUsesWith(r);
        ci->eraseFromParent();
    }
}

// CUDA's device faults (src/cuda.rs, sticky context errors): a `trap` (llvm.trap; the AGX trap instruction does
// nothing, ptx-re-blockers B21) and a failed device assert (__assertfail) record themselves in the module variable
// __zluda_fault ([8 x i32]: 0 flags, bit 0 trap, bit 1 assert; 1 line; 2-3 message, 4-5 file, 6-7 function, as
// 64-bit generic addresses of the first assert to store them), which the host reads after each launch. The thread
// then returns (agx-codegen-prepare: an unreachable after llvm.trap returns), as on the formal model's fault.
static void faultReporting(Module &m)
{
    std::vector<CallInst *> traps, asserts;
    for (Function &f : m)
        for (Instruction &i : instructions(f))
            if (auto *ci = dyn_cast<CallInst>(&i))
                if (auto *callee = dyn_cast<Function>(ci->getCalledOperand()->stripPointerCasts()))
                {
                    if (callee->getIntrinsicID() == Intrinsic::trap)
                        traps.push_back(ci);
                    else if (callee->getName() == "__zluda_ptx_impl___assertfail")
                        asserts.push_back(ci);
                }
    if (traps.empty() && asserts.empty())
        return;
    LLVMContext &c = m.getContext();
    Type *i32 = Type::getInt32Ty(c), *i64 = Type::getInt64Ty(c), *i8 = Type::getInt8Ty(c);
    auto *ty = ArrayType::get(i32, 8);
    auto *fw = new GlobalVariable(m, ty, false, GlobalValue::ExternalLinkage, ConstantAggregateZero::get(ty),
                                  "__zluda_fault", nullptr, GlobalValue::NotThreadLocal, amd::Global);
    fw->setAlignment(Align(16));
    auto flag = [&](IRBuilder<> &b, uint32_t bit) {
        b.CreateAtomicRMW(AtomicRMWInst::Or, fw, b.getInt32(bit), MaybeAlign(4), AtomicOrdering::Monotonic);
    };
    auto as64 = [&](IRBuilder<> &b, Value *v) -> Value * {
        if (v->getType()->isPointerTy())
            return b.CreatePtrToInt(v, i64);
        return b.CreateZExtOrTrunc(v, i64);
    };
    for (CallInst *ci : traps)
    {
        IRBuilder<> b(ci);
        flag(b, 1);
    }
    for (CallInst *ci : asserts)
    {
        IRBuilder<> b(ci);
        // the first assert's arguments: the flag word's previous value tells whether another was first
        Value *old = b.CreateAtomicRMW(AtomicRMWInst::Or, fw, b.getInt32(2), MaybeAlign(4), AtomicOrdering::Monotonic);
        Value *first = b.CreateICmpEQ(b.CreateAnd(old, 2), b.getInt32(0));
        Instruction *t = SplitBlockAndInsertIfThen(first, ci->getIterator(), false);
        IRBuilder<> s(t);
        auto at = [&](uint64_t off) { return s.CreateConstInBoundsGEP1_64(i8, fw, off); };
        if (ci->arg_size() >= 4)
        {
            s.CreateStore(s.CreateZExtOrTrunc(ci->getArgOperand(2)->getType()->isPointerTy()
                                                  ? s.CreatePtrToInt(ci->getArgOperand(2), i32)
                                                  : ci->getArgOperand(2), i32),
                          at(4), true);
            s.CreateStore(as64(s, ci->getArgOperand(0)), at(8), true);
            s.CreateStore(as64(s, ci->getArgOperand(1)), at(16), true);
            s.CreateStore(as64(s, ci->getArgOperand(3)), at(24), true);
        }
    }
}

// PTX `exit` in a .func (ptx/src/pass/llvm/emit.rs: a call of the marker __zluda_ptx_exit, then unreachable) ends
// the thread. Once every function is inlined into its kernel, each call becomes the kernel's return: the block is
// cut at the call and returns there. A call left in a function that could not be inlined (recursion) has no
// kernel to return from; it stays unreachable, as it was.
static void lowerThreadExit(Module &m)
{
    Function *marker = m.getFunction("__zluda_ptx_exit");
    if (!marker)
        return;
    std::vector<CallInst *> calls;
    for (User *u : marker->users())
        if (auto *ci = dyn_cast<CallInst>(u))
            calls.push_back(ci);
    for (CallInst *ci : calls)
    {
        Function *f = ci->getFunction();
        BasicBlock *bb = ci->getParent();
        // everything from the call to the block's end (the unreachable, or code after an inlined call) goes
        while (&bb->back() != ci)
        {
            Instruction *last = &bb->back();
            for (BasicBlock *succ : successors(last->getParent()))
                if (last->isTerminator())
                    succ->removePredecessor(bb);
            last->replaceAllUsesWith(PoisonValue::get(last->getType()));
            last->eraseFromParent();
        }
        ci->eraseFromParent();
        IRBuilder<> b(bb);
        if (f->getCallingConv() == CallingConv::AMDGPU_KERNEL && f->getReturnType()->isVoidTy())
            b.CreateRetVoid();
        else
            b.CreateUnreachable();
    }
    if (marker->use_empty())
        marker->eraseFromParent();
}

// The instructions Metal's AIR reader (LLVM-5-era bitcode, as the AIR writer of the LLVM fork emits it) has no
// encoding for: switch becomes a chain of compares and branches, fneg x becomes fsub -0.0, x (Metal's own form)
static void legalizeForAirReader(Module &m)
{
    bool hasSwitch = false;
    for (Function &f : m)
        for (BasicBlock &bb : f)
            hasSwitch |= isa<SwitchInst>(bb.getTerminator());
    if (hasSwitch)
    {
        legacy::PassManager pm;
        pm.add(createLowerSwitchPass());
        pm.run(m);
    }
    for (Function &f : m)
        for (Instruction &i : make_early_inc_range(instructions(f)))
            if (auto *ci = dyn_cast<CallInst>(&i); ci && ci->getCalledFunction() &&
                                                   ci->getCalledFunction()->getName().starts_with("air.atomic.") &&
                                                   ci->arg_size() && ci->getArgOperand(0)->getType()->isPointerTy() &&
                                                   !isa<IntToPtrInst>(ci->getArgOperand(0)) &&
                                                   !isa<GlobalVariable>(ci->getArgOperand(0)))
            {
                // the writer types pointers: the atomic's object gets a pointer of its own (from its address), so
                // that a pointer also used as bytes or as another width (a GEP of i8, a 32-bit atomic beside a
                // 64-bit one) is not given two types
                IRBuilder<> b(ci);
                Value *p = ci->getArgOperand(0);
                ci->setArgOperand(0, b.CreateIntToPtr(b.CreatePtrToInt(p, b.getInt64Ty()), p->getType()));
            }
            else if (auto *fr = dyn_cast<FreezeInst>(&i))
            {
                // the AIR format predates freeze: an undefined operand stays some value of its type
                Value *v = fr->getOperand(0);
                if (isa<UndefValue>(v))
                    v = Constant::getNullValue(v->getType());
                fr->replaceAllUsesWith(v);
                fr->eraseFromParent();
            }
            else if (i.getOpcode() == Instruction::FNeg)
            {
                IRBuilder<> b(&i);
                b.setFastMathFlags(i.getFastMathFlags());
                Value *v = b.CreateFSub(ConstantFP::getNegativeZero(i.getType()), i.getOperand(0));
                v->takeName(&i);
                i.replaceAllUsesWith(v);
                i.eraseFromParent();
            }
}


// ---- 64-bit atomics ----
// Metal's atomics on Apple GPUs (M2) are 32-bit: a 64-bit atomic (or one of a double) runs under a spin lock, one
// 32-bit word of a zeroed table in device memory (a device global, so in the module's globals buffer) picked by the
// address. A thread that does not get the lock leaves the loop iteration without waiting, and the one holding it does
// its operation and releases it in the same iteration, so threads of one SIMD-group spinning on a lock held by another
// of the group cannot keep it from running. The value's words are read and written with 32-bit atomics, coherent
// across threadgroups. Plain (non-atomic) accesses of the value are not ordered with the lock.
static const char *ATOMIC_LOCKS = "__zluda_atomic_locks";
constexpr unsigned ATOMIC_LOCK_COUNT = 1024;

static bool isWideAtomic(Instruction &i)
{
    Type *t = nullptr;
    if (auto *rmw = dyn_cast<AtomicRMWInst>(&i))
        t = rmw->getValOperand()->getType();
    else if (auto *cx = dyn_cast<AtomicCmpXchgInst>(&i))
        t = cx->getNewValOperand()->getType();
    else if (auto *ld = dyn_cast<LoadInst>(&i); ld && ld->isAtomic())
        t = ld->getType();
    else if (auto *st = dyn_cast<StoreInst>(&i); st && st->isAtomic())
        t = st->getValueOperand()->getType();
    return t && t->getPrimitiveSizeInBits() == 64;
}

// After linking (before a module is split into passes): the lock table, kept like the PTX variables so that every
// pass lays out the same globals buffer
static void addAtomicLockTable(Module &m)
{
    bool wide = false;
    for (Function &f : m)
        for (Instruction &i : instructions(f))
            wide |= isWideAtomic(i);
    if (!wide || m.getNamedGlobal(ATOMIC_LOCKS))
        return;
    auto *t = ArrayType::get(Type::getInt32Ty(m.getContext()), ATOMIC_LOCK_COUNT);
    auto *gv = new GlobalVariable(m, t, false, GlobalValue::ExternalLinkage, Constant::getNullValue(t), ATOMIC_LOCKS,
                                  nullptr, GlobalValue::NotThreadLocal, amd::Global);
    gv->setAlignment(Align(16));
    g_ptxVars.insert(ATOMIC_LOCKS);
}

// After the address spaces are AIR's, before the device globals are laid out: every 64-bit atomic as 32-bit atomics
// under its lock (which phase 4 lowers like any other)
static void lowerWideAtomics(Module &m)
{
    GlobalVariable *table = m.getNamedGlobal(ATOMIC_LOCKS);
    for (Function &f : m)
    {
        SmallVector<Instruction *, 8> work;
        for (Instruction &i : instructions(f))
            if (isWideAtomic(i))
                work.push_back(&i);
        for (Instruction *i : work)
        {
            if (!table)
                fail("64-bit atomic without the lock table");
            LLVMContext &c = m.getContext();
            Type *i32 = Type::getInt32Ty(c), *i64 = Type::getInt64Ty(c);
            Value *ptr = getLoadStorePointerOperand(i);
            if (!ptr)
                ptr = isa<AtomicRMWInst>(i) ? cast<AtomicRMWInst>(i)->getPointerOperand()
                                            : cast<AtomicCmpXchgInst>(i)->getPointerOperand();
            unsigned as = ptr->getType()->getPointerAddressSpace();
            if (as != air::Device && as != air::Threadgroup)
            {
                // private memory: nothing else sees it
                if (auto *ld = dyn_cast<LoadInst>(i))
                    ld->setAtomic(AtomicOrdering::NotAtomic);
                else if (auto *st = dyn_cast<StoreInst>(i))
                    st->setAtomic(AtomicOrdering::NotAtomic);
                else
                    fail("64-bit atomic outside device and threadgroup memory");
                continue;
            }
            Type *vt = isa<LoadInst>(i) ? i->getType()
                       : isa<StoreInst>(i) ? cast<StoreInst>(i)->getValueOperand()->getType()
                       : isa<AtomicRMWInst>(i) ? cast<AtomicRMWInst>(i)->getValOperand()->getType()
                                               : cast<AtomicCmpXchgInst>(i)->getNewValOperand()->getType();
            BasicBlock *pre = i->getParent();
            BasicBlock *exit = pre->splitBasicBlock(i->getIterator(), "wide.atomic.end");
            pre->getTerminator()->eraseFromParent();
            BasicBlock *loop = BasicBlock::Create(c, "wide.atomic.try", &f, exit);
            BasicBlock *crit = BasicBlock::Create(c, "wide.atomic.locked", &f, exit);
            BasicBlock *latch = BasicBlock::Create(c, "wide.atomic.next", &f, exit);
            IRBuilder<> b(pre);
            Value *slot = b.CreateAnd(b.CreateLShr(b.CreatePtrToInt(ptr, i64), 3), ATOMIC_LOCK_COUNT - 1);
            Value *lock = b.CreateGEP(table->getValueType(), table, {b.getInt64(0), slot});
            Value *lo = b.CreateGEP(i32, ptr, b.getInt64(0)), *hi = b.CreateGEP(i32, ptr, b.getInt64(1));
            b.CreateBr(loop);
            b.SetInsertPoint(loop);
            auto *got = b.CreateAtomicCmpXchg(lock, b.getInt32(0), b.getInt32(1), MaybeAlign(4),
                                              AtomicOrdering::Acquire, AtomicOrdering::Monotonic);
            Value *ok = b.CreateExtractValue(got, 1);
            b.CreateCondBr(ok, crit, latch);
            b.SetInsertPoint(crit);
            b.CreateFence(AtomicOrdering::Acquire);
            auto word = [&](Value *p) {
                return b.CreateAtomicRMW(AtomicRMWInst::Or, p, b.getInt32(0), MaybeAlign(4), AtomicOrdering::Monotonic);
            };
            Value *oldBits = b.CreateOr(b.CreateZExt(word(lo), i64), b.CreateShl(b.CreateZExt(word(hi), i64), 32));
            Value *old = vt->isIntegerTy() ? oldBits : b.CreateBitCast(oldBits, vt);
            Value *nv = nullptr, *success = nullptr;
            if (auto *rmw = dyn_cast<AtomicRMWInst>(i))
            {
                Value *v = rmw->getValOperand();
                switch (rmw->getOperation())
                {
                case AtomicRMWInst::Xchg: nv = v; break;
                case AtomicRMWInst::Add: nv = b.CreateAdd(old, v); break;
                case AtomicRMWInst::Sub: nv = b.CreateSub(old, v); break;
                case AtomicRMWInst::And: nv = b.CreateAnd(old, v); break;
                case AtomicRMWInst::Nand: nv = b.CreateNot(b.CreateAnd(old, v)); break;
                case AtomicRMWInst::Or: nv = b.CreateOr(old, v); break;
                case AtomicRMWInst::Xor: nv = b.CreateXor(old, v); break;
                case AtomicRMWInst::Max: nv = b.CreateSelect(b.CreateICmpSGT(old, v), old, v); break;
                case AtomicRMWInst::Min: nv = b.CreateSelect(b.CreateICmpSLT(old, v), old, v); break;
                case AtomicRMWInst::UMax: nv = b.CreateSelect(b.CreateICmpUGT(old, v), old, v); break;
                case AtomicRMWInst::UMin: nv = b.CreateSelect(b.CreateICmpULT(old, v), old, v); break;
                case AtomicRMWInst::FAdd: nv = b.CreateFAdd(old, v); break;
                case AtomicRMWInst::FSub: nv = b.CreateFSub(old, v); break;
                case AtomicRMWInst::FMax: nv = b.CreateMaxNum(old, v); break;
                case AtomicRMWInst::FMin: nv = b.CreateMinNum(old, v); break;
                case AtomicRMWInst::UIncWrap:
                    nv = b.CreateSelect(b.CreateICmpUGE(old, v), ConstantInt::get(vt, 0), b.CreateAdd(old, ConstantInt::get(vt, 1)));
                    break;
                case AtomicRMWInst::UDecWrap:
                    nv = b.CreateSelect(b.CreateOr(b.CreateICmpEQ(old, ConstantInt::get(vt, 0)), b.CreateICmpUGT(old, v)), v,
                                        b.CreateSub(old, ConstantInt::get(vt, 1)));
                    break;
                default:
                    fail("unsupported 64-bit atomicrmw operation");
                }
            }
            else if (auto *cx = dyn_cast<AtomicCmpXchgInst>(i))
            {
                success = b.CreateICmpEQ(old, cx->getCompareOperand());
                nv = b.CreateSelect(success, cx->getNewValOperand(), old);
            }
            else if (auto *st = dyn_cast<StoreInst>(i))
                nv = st->getValueOperand();
            if (nv)
            {
                Value *bits = vt->isIntegerTy() ? nv : b.CreateBitCast(nv, i64);
                b.CreateAtomicRMW(AtomicRMWInst::Xchg, lo, b.CreateTrunc(bits, i32), MaybeAlign(4), AtomicOrdering::Monotonic);
                b.CreateAtomicRMW(AtomicRMWInst::Xchg, hi, b.CreateTrunc(b.CreateLShr(bits, 32), i32), MaybeAlign(4),
                                  AtomicOrdering::Monotonic);
            }
            b.CreateFence(AtomicOrdering::Release);
            b.CreateAtomicRMW(AtomicRMWInst::Xchg, lock, b.getInt32(0), MaybeAlign(4), AtomicOrdering::Monotonic);
            b.CreateBr(latch);
            b.SetInsertPoint(latch);
            PHINode *res = b.CreatePHI(vt, 2);
            res->addIncoming(old, crit);
            res->addIncoming(PoisonValue::get(vt), loop);
            PHINode *succ = nullptr;
            if (success)
            {
                succ = b.CreatePHI(b.getInt1Ty(), 2);
                succ->addIncoming(success, crit);
                succ->addIncoming(b.getFalse(), loop);
            }
            b.CreateCondBr(ok, exit, loop);
            b.SetInsertPoint(i);
            if (auto *cx = dyn_cast<AtomicCmpXchgInst>(i))
            {
                Value *r = b.CreateInsertValue(PoisonValue::get(cx->getType()), res, 0);
                i->replaceAllUsesWith(b.CreateInsertValue(r, succ, 1));
            }
            else if (!isa<StoreInst>(i))
                i->replaceAllUsesWith(res);
            i->eraseFromParent();
        }
    }
}

void lowerModuleToAir(Module &m, std::vector<KernelInfo> &kernels, DeviceGlobals &globals)
{
    lowerIEEEHelperCalls(m);
    // a PTX body that falls off its end returns
    for (Function &f : m)
        for (BasicBlock &bb : f)
            if (!bb.getTerminator())
            {
                IRBuilder<> rb(&bb);
                if (f.getReturnType()->isVoidTy())
                    rb.CreateRetVoid();
                else
                    rb.CreateUnreachable();
            }
    // strictfp would keep the helpers from inlining before the modes are resolved (Metal: the constraints are
    // dropped, or kept on the intrinsics alone for the writer)
    for (Function &f : m)
        {
            f.removeFnAttr(Attribute::StrictFP);
            for (Instruction &i : instructions(f))
                if (auto *cb = dyn_cast<CallBase>(&i))
                    cb->removeFnAttr(Attribute::StrictFP);
        }
    // ---- Phase 1: AMDGPU-numbered cleanup ----
    std::vector<Function *> kernelBodies;
    for (Function &f : m)
    {
        if (f.isDeclaration())
            continue;
        if (f.getCallingConv() == CallingConv::AMDGPU_KERNEL)
        {
            kernelBodies.push_back(&f);
            continue;
        }
        f.setLinkage(GlobalValue::InternalLinkage);
        f.removeFnAttr(Attribute::NoInline);
        f.removeFnAttr(Attribute::OptimizeNone);
        f.addFnAttr(Attribute::AlwaysInline);
    }
    for (Function *k : kernelBodies)
        k->removeFnAttr(Attribute::OptimizeNone);
    // Threadgroup globals: Metal's threadgroup variables are module-scope
    // globals without an initializer value (undef).
    for (GlobalVariable &gv : m.globals())
    {
        if (gv.getAddressSpace() == amd::Shared)
        {
            // PTX .shared variables have no initial value (the helper library's zero
            // initializers are only C++ syntax)
            if (auto *at = dyn_cast<ArrayType>(gv.getValueType()); at && at->getNumElements() == 0)
                continue; // dynamic shared memory, bound as a kernel argument
            gv.setInitializer(UndefValue::get(gv.getValueType()));
            gv.setLinkage(GlobalValue::InternalLinkage);
        }
        else if (!gv.isDeclaration() && !g_ptxVars.count(gv.getName().str()))
        {
            gv.setLinkage(GlobalValue::InternalLinkage);
        }
        gv.setVisibility(GlobalValue::DefaultVisibility);
    }
    hideSourceNaNs(m);
    explicitFtzIdentities(m);
    lap("prepare");
    runCleanup(m, true, true);
    lap("inline+cleanup");
    lowerThreadExit(m);
    resolveCluster(m);
    // the per-thread stack before PointerRecovery: alloca's integer results keep their local provenance (isspacep)
    resolveLocalStack(m);
    runCleanup(m, false, true);
    lap("cleanup2");
    for (int iter = 0; iter < 4; iter++)
    {
        // address arithmetic folded into constant expressions (ptrtoint (addrspacecast @shared)
        // + 4) is invisible to PointerRecovery: make it instructions first
        {
            std::vector<Constant *> cs;
            for (GlobalVariable &gv : m.globals())
                if (!gv.use_empty())
                    cs.push_back(&gv);
            convertUsersOfConstantsToInstructions(cs);
        }
        bool changed = false;
        for (Function &f : m)
            if (!f.isDeclaration())
                changed |= PointerRecovery(f).run();
        if (!changed)
            break;
        runCleanup(m, false, true);
    }
    lap("pointer-recovery");
    canonicalizeFoldedNaNs(m);
    if (g_portable_air)
        dropBackendCanonicalNaNs(m);
    if (getenv("ZLUDA_AIR_DEBUG_RECOVERED"))
        m.print(errs(), nullptr);
    scanGenericWindows(m);
    resolveIsSpacep(m);
    resolveGenericWindows(m);
    for (Function &f : m)
        if (!f.isDeclaration() && f.getCallingConv() != CallingConv::AMDGPU_KERNEL && !f.use_empty())
            fail("function could not be inlined into its kernel (recursion is not supported): " + f.getName());
    if (getenv("ZLUDA_AIR_DEBUG_RESOLVED"))
        m.print(errs(), nullptr);
    for (Function &f : m)
        for (Instruction &i : instructions(f))
            if (auto *asc = dyn_cast<AddrSpaceCastInst>(&i))
            {
                unsigned s = asc->getSrcAddressSpace(), d = asc->getDestAddressSpace();
                bool sGenericish = s == amd::Flat || s == amd::Global;
                bool dGenericish = d == amd::Flat || d == amd::Global;
                if (!(sGenericish && dGenericish))
                    fail("generic pointer to non-global memory could not be resolved statically in " + f.getName() +
                         ": " + toString(asc));
            }

    exposeThreadgroupGlobals(m);
    if (g_portable_air)
        portableFPModes(m);
    else if (g_keep_directed)
    {
        // Metal through the AIR writer: the directed roundings as constrained intrinsics, which its air-emulate-f64
        // computes exactly; the denormal tags are the AGX backend's
        unsigned keepKind = m.getContext().getMDKindID("agx.keep-denormals");
        std::vector<FCmpInst *> compares;
        for (Function &f : m)
        {
            resolveFPModes(f);
            for (Instruction &i : instructions(f))
            {
                // (metalIeeeF32: the AIR writer emulates the IEEE operations, the rest keep the hardware's)
                if (metalIeeeF32() && isF32Op(i) && !i.getMetadata(keepKind))
                    i.setMetadata("air.flush.harmless", MDNode::get(m.getContext(), {}));
                if (metalIeeeF32() && isa<FCmpInst>(i) && i.getMetadata(keepKind))
                    compares.push_back(cast<FCmpInst>(&i));
                i.setMetadata(keepKind, nullptr);
            }
            for (FCmpInst *fc : compares)
                ieeeF32Compare(fc);
            compares.clear();
        }
        flushFtzRegions(m);
        if (!g_fp_fast && !getenv("ZLUDA_METAL_RAW_NANS"))
            canonicalNaNsMetal(m);
    }
    lowerNoDenormalHelperCalls(m);
    lap("fp-modes");

    // ---- Phase 2: AIR address spaces ----
    spillShared(m);
    remapAddressSpaces(m);
    fixSpilledShared(m);

    // ---- Phase 3: kernel entry points ----
    std::vector<Function *> bodies;
    for (Function &f : m)
        if (f.getCallingConv() == CallingConv::AMDGPU_KERNEL && !f.isDeclaration())
            bodies.push_back(&f);
    if (!g_portable_air)
        lowerWideAtomics(m);
    globals = collectDeviceGlobals(m);
    for (Function *f : bodies)
        kernels.push_back(buildKernelWrapper(m, f, globals));
    for (DeviceGlobal &g : globals.vars)
    {
        if (!g.gv->use_empty())
            fail("device variable " + g.name + " is used outside of a kernel");
        g.gv->eraseFromParent();
        g.gv = nullptr;
    }

    lap("entry-points");
    // ---- Phase 4: instruction / intrinsic lowering ----
    for (Function &f : m)
    {
        SmallVector<Instruction *, 32> work;
        for (Instruction &i : instructions(f))
            work.push_back(&i);
        for (Instruction *i : work)
        {
            // atomics on private memory (a thread's own variables, reached through a generic address): no other
            // thread sees it, so a plain load / operation / store
            if (auto *rmw = dyn_cast<AtomicRMWInst>(i); rmw && rmw->getPointerAddressSpace() == air::Thread)
            {
                lowerAtomicRMWInst(rmw);
                continue;
            }
            if (auto *cx = dyn_cast<AtomicCmpXchgInst>(i); cx && cx->getPointerAddressSpace() == air::Thread)
            {
                lowerAtomicCmpXchgInst(cx);
                continue;
            }
            if (auto *ld = dyn_cast<LoadInst>(i); ld && ld->isAtomic() && ld->getPointerAddressSpace() == air::Thread)
            {
                ld->setAtomic(AtomicOrdering::NotAtomic);
                continue;
            }
            if (auto *st = dyn_cast<StoreInst>(i); st && st->isAtomic() && st->getPointerAddressSpace() == air::Thread)
            {
                st->setAtomic(AtomicOrdering::NotAtomic);
                continue;
            }
            if (auto *rmw = dyn_cast<AtomicRMWInst>(i))
                lowerAtomicRMW(rmw);
            else if (auto *cx = dyn_cast<AtomicCmpXchgInst>(i))
                lowerCmpXchg(cx);
            else if (auto *fence = dyn_cast<FenceInst>(i))
            {
                IRBuilder<> b(fence);
                unsigned scope = fence->getSyncScopeID() == SyncScope::SingleThread ? SCOPE_THREADGROUP : SCOPE_DEVICE;
                callAir(b, "air.atomic.fence", b.getVoidTy(),
                        {b.getInt32(3), b.getInt32(MEMORY_ORDER_SEQ_CST), b.getInt32(scope)});
                fence->eraseFromParent();
            }
            else if (auto *ld = dyn_cast<LoadInst>(i); ld && ld->isAtomic())
                lowerAtomicLoadStore(ld);
            else if (auto *st = dyn_cast<StoreInst>(i); st && st->isAtomic())
                lowerAtomicLoadStore(st);
            else if (auto *ci = dyn_cast<CallInst>(i))
                lowerIntrinsic(ci);
        }
    }
    for (Function &f : m)
        if (f.isDeclaration() && !f.use_empty() && !f.getName().starts_with("air.") && !f.isIntrinsic())
            fail("unresolved external function: " + f.getName());
    for (Function &f : m)
        f.setCallingConv(CallingConv::C);
    if (!g_portable_air)
        legalizeForAirReader(m);
    // Metal GPUs have no double precision arithmetic (portable AIR keeps it: air-emulate-f64)
    if (!getenv("ZLUDA_METAL_ALLOW_F64") && !g_portable_air && !g_keep_f64)
        for (Function &f : m)
            for (Instruction &i : instructions(f))
            {
                bool usesF64 = i.getType()->getScalarType()->isDoubleTy();
                for (Value *op : i.operands())
                    usesF64 |= op->getType()->getScalarType()->isDoubleTy();
                if (usesF64)
                    fail("kernel " + f.getName() + " uses 64-bit floating point, which Metal does not support: " +
                         toString(&i));
            }
    stripTargetAttributes(m);
    // static shared memory size, for reporting
    const DataLayout &dl = m.getDataLayout();
    for (KernelInfo &k : kernels)
        for (GlobalVariable &gv : m.globals())
            if (gv.getAddressSpace() == air::Threadgroup && !isDynamicSharedGlobal(gv))
                for (User *u : gv.users())
                    if (auto *i = dyn_cast<Instruction>(u); i && i->getFunction()->getName() == k.name)
                    {
                        k.staticShared += dl.getTypeAllocSize(gv.getValueType());
                        break;
                    }
    addModuleMetadata(m);
    lap("intrinsics");
}

std::unique_ptr<Module> parse(LLVMContext &ctx, const void *data, size_t len, StringRef name)
{
    auto buf = MemoryBuffer::getMemBuffer(StringRef((const char *)data, len), name, false);
    auto mod = parseBitcodeFile(buf->getMemBufferRef(), ctx);
    if (!mod)
        fail("cannot parse bitcode " + name + ": " + toString(mod.takeError()));
    return std::move(*mod);
}

// the helper library, read lazily: linking materializes only the functions the module uses (the buffer is the
// caller's and outlives the module)
std::unique_ptr<Module> parseLazy(LLVMContext &ctx, const void *data, size_t len, StringRef name)
{
    MemoryBufferRef buf(StringRef((const char *)data, len), name);
    auto mod = getLazyBitcodeModule(buf, ctx);
    if (!mod)
        fail("cannot parse bitcode " + name + ": " + toString(mod.takeError()));
    if (Error e = (*mod)->materializeMetadata()) // (as llvm-link: the module-level metadata before linking)
        fail("cannot parse bitcode " + name + ": " + toString(std::move(e)));
    return std::move(*mod);
}

std::string writeBitcode(const Module &m)
{
    std::string out;
    raw_string_ostream os(out);
    WriteBitcodeToFile(m, os);
    os.flush();
    return out;
}

// Make a copy of `m` that only keeps kernel `name` (Metal libraries store one
// module per function).
std::unique_ptr<Module> extractKernel(const Module &m, StringRef name)
{
    ValueToValueMapTy vmap;
    // only this kernel's body is copied (the other kernels become declarations, removed below): after inlining the
    // kernels are the only definitions, and copying all of them for each kernel made writing K kernels O(K^2)
    // (ZLUDA_AIR_CLONE_ALL=1: the full copy)
    static const bool cloneAll = getenv("ZLUDA_AIR_CLONE_ALL") != nullptr;
    std::unique_ptr<Module> copy = CloneModule(m, vmap, [&](const GlobalValue *gv) {
        return cloneAll || !isa<Function>(gv) || gv->getName() == name;
    });
    for (Function &f : *copy)
        if (!f.isDeclaration() && f.getName() != name)
            f.setLinkage(GlobalValue::InternalLinkage);
    NamedMDNode *kernelsMd = copy->getNamedMetadata("air.kernel");
    std::vector<MDNode *> keep;
    for (MDNode *n : kernelsMd->operands())
    {
        auto *fmd = cast<ValueAsMetadata>(n->getOperand(0));
        if (fmd->getValue()->getName() == name)
            keep.push_back(n);
    }
    kernelsMd->clearOperands();
    for (MDNode *n : keep)
        kernelsMd->addOperand(n);
    // drop other kernels
    std::vector<Function *> dead;
    for (Function &f : *copy)
        if (!f.isDeclaration() && f.getName() != name)
            dead.push_back(&f);
    for (Function *f : dead)
    {
        f->replaceAllUsesWith(PoisonValue::get(f->getType()));
        f->eraseFromParent();
    }
    // (the other kernels' declarations, now unreferenced)
    std::vector<Function *> unused;
    for (Function &f : *copy)
        if (f.isDeclaration() && f.use_empty() && f.getName() != name)
            if (const Function *src = m.getFunction(f.getName()); src && !src->isDeclaration())
            unused.push_back(&f);
    for (Function *f : unused)
        f->eraseFromParent();
    ModuleAnalysisManager mam;
    PassBuilder pb;
    pb.registerModuleAnalyses(mam);
    GlobalDCEPass().run(*copy, mam);
    return copy;
}

char *dupString(const std::string &s)
{
    char *p = (char *)malloc(s.size() + 1);
    memcpy(p, s.data(), s.size());
    p[s.size()] = 0;
    return p;
}

} // namespace

extern "C" int zluda_air_lower(const ZludaAirInput *input, ZludaAirOutput *output, char **error)
{
    *error = nullptr;
    memset(output, 0, sizeof(*output));
    try
    {
        LLVMContext ctx;
        g_times = getenv("ZLUDA_COMPILE_TIMES") != nullptr;
        g_t0 = std::chrono::steady_clock::now();
        g_portable_air = input->portable_air != 0;
        g_keep_f64 = input->keep_f64 != 0;
        g_keep_directed = input->keep_f64 == 2;
        g_spillShared = input->spill_shared;
        g_fp_fast = input->fp_fast != 0;
        g_fp_ftz = input->fp_ftz != 0;
        std::unique_ptr<Module> main = parse(ctx, input->main_bc, input->main_len, "main");
        if (getenv("ZLUDA_AIR_DEBUG_INPUT"))
            main->print(errs(), nullptr);
        // PTX registers are allocas of the translator; the formal model reads an unwritten register as 0
        for (Function &f : *main)
            if (!f.isDeclaration())
                for (Instruction &i : f.getEntryBlock())
                    if (auto *ai = dyn_cast<AllocaInst>(&i))
                        if (ai->isStaticAlloca() && ai->getAllocatedType()->isSingleValueType() && ai->getNextNode())
                            new StoreInst(Constant::getNullValue(ai->getAllocatedType()), ai, ai->getNextNode());
        if (input->attributes_bc)
        {
            auto attrs = parse(ctx, input->attributes_bc, input->attributes_len, "attributes");
            if (Linker::linkModules(*main, std::move(attrs), Linker::LinkOnlyNeeded))
                fail("failed to link attributes module");
        }
        g_ptxShared.clear();
        g_ptxVars.clear();
        for (GlobalVariable &gv : main->globals())
        {
            if (gv.getAddressSpace() == amd::Shared)
                g_ptxShared.insert(gv.getName().str());
            if ((gv.getAddressSpace() == amd::Global || gv.getAddressSpace() == amd::Constant) && !gv.isDeclaration() &&
                gv.hasName() && !gv.getValueType()->isStructTy()) // not .texref / .surfref
                g_ptxVars.insert(gv.getName().str());
        }
        // CUDA's device heap: PTX `call malloc` / `call free` (extern .func declarations) are the helper library's
        // (ptx/lib/metal_impl/devrt.inc)
        for (const char *name : {"malloc", "free"})
            if (Function *f = main->getFunction(name); f && f->isDeclaration())
                f->setName(std::string("__zluda_ptx_impl_") + name);
        lap("parse-main");
        auto impl = parseLazy(ctx, input->impl_bc, input->impl_len, "zluda_ptx_metal_impl");
        lap("parse-impl");
        // the helpers are __attribute__((used)) so that clang keeps them all in the bitcode; the module's
        // llvm.used / llvm.compiler.used lists (appending variables, which LinkOnlyNeeded always links) would make
        // the linker bring in (and the cleanup inline and optimize) every one. They become private variables that
        // nothing references (not erased: the lazily read module's value table still refers to them).
        for (const char *n : {"llvm.used", "llvm.compiler.used"})
            if (GlobalVariable *gv = impl->getGlobalVariable(n))
            {
                gv->setName(std::string("__zluda_impl_") + (n + 5));
                gv->setLinkage(GlobalValue::PrivateLinkage);
            }
        // The linked functions take the module's data layout and triple (ZLUDA's: none, so 64-bit pointers in every
        // address space while the pointers are recovered). The library's own must stay while it is read lazily (its
        // allocas are in its alloca address space), and the linker gives a module without one the library's: the
        // module's are restored after linking.
        // Fast mode: texture fetches use the library's float sampler (texture.inc: the _fast entry points), within a
        // few ulp of the strict one's binary64 filtering and a fraction of its size
        if (g_fp_fast)
            for (const char *n : {"tex_v4_32", "tex_v4_16", "tex_v2_f16x2"})
                if (Function *f = main->getFunction(std::string("__zluda_ptx_impl_") + n); f && f->isDeclaration())
                    f->setName(std::string("__zluda_ptx_impl_") + n + "_fast");
        // (and the plain f16 / bf16 mma forms: matrix.inc's mma_m16n8_h_*_fast and upstream's mma_sync_aligned_m16n8k16_*
        // names, binary32 sums)
        if (g_fp_fast)
            for (Function &f : *main)
                if (f.isDeclaration() &&
                    (f.getName().starts_with("__zluda_ptx_impl_mma_m16n8_h_") ||
                     f.getName() == "__zluda_ptx_impl_mma_sync_aligned_m16n8k16_row_col_f32_f16_f16_f32" ||
                     f.getName() == "__zluda_ptx_impl_mma_sync_aligned_m16n8k16_row_col_f32_bf16_bf16_f32") &&
                    !f.getName().ends_with("_fast"))
                    f.setName(f.getName() + "_fast");
        std::string mainDL = main->getDataLayoutStr(), mainTriple = main->getTargetTriple();
        if (Linker::linkModules(*main, std::move(impl), Linker::LinkOnlyNeeded))
            fail("failed to link Metal implementation library");
        main->setDataLayout(mainDL);
        main->setTargetTriple(mainTriple);
        // the library's floating point mode flag (matrix.inc __zluda_fp_fast): its loads become the mode's constant
        if (GlobalVariable *ff = main->getNamedGlobal("__zluda_fp_fast"))
        {
            convertUsersOfConstantsToInstructions({ff});
            SmallVector<LoadInst *, 8> loads;
            for (User *u : ff->users())
                if (auto *ld = dyn_cast<LoadInst>(u))
                    loads.push_back(ld);
                else
                    fail("__zluda_fp_fast is used other than by loads");
            for (LoadInst *ld : loads)
            {
                if (!ld->getType()->isIntegerTy())
                    fail("__zluda_fp_fast is loaded as a non-integer");
                ld->replaceAllUsesWith(ConstantInt::get(ld->getType(), g_fp_fast ? 1 : 0));
                ld->eraseFromParent();
            }
            ff->eraseFromParent();
        }
        lap("link-impl");
        adaptHelperCalls(*main);
        markConvergent(*main);
        if (!g_portable_air)
            addAtomicLockTable(*main);
        faultReporting(*main);
        if (g_fp_fast)
            fastFPHelpers(*main);
        if (getenv("ZLUDA_AIR_DEBUG"))
            main->print(errs(), nullptr);
        // Every kernel gets all of its callees inlined, so a module of many large kernels (Blender Cycles: 78, each
        // with the whole shading library) would hold every inlined copy at once. Modules of more than
        // ZLUDA_AIR_KERNELS_PER_PASS kernels (default 8) are lowered in passes over copies of the linked module that
        // keep only those kernels. The device-globals layout is the module's PTX variables (external, so in every
        // copy) and must come out the same from each pass.
        std::vector<std::string> kernelNames;
        for (Function &f : *main)
            if (!f.isDeclaration() && f.getCallingConv() == CallingConv::AMDGPU_KERNEL)
                kernelNames.push_back(f.getName().str());
        size_t perPass = 8;
        if (const char *e = getenv("ZLUDA_AIR_KERNELS_PER_PASS"))
            perPass = (size_t)std::max(1L, atol(e));
        const bool onePass = kernelNames.size() <= perPass;
        // A pass would internalize (and drop) the helper library's device globals that its kernels do not use
        // (device printf, __zluda_fault): kept like the PTX variables, every pass lays out the same buffer.
        if (!onePass)
            for (GlobalVariable &gv : main->globals())
                if (gv.getAddressSpace() == amd::Global && !gv.isDeclaration() && gv.hasName())
                    g_ptxVars.insert(gv.getName().str());
        std::vector<KernelInfo> kernels;
        std::vector<std::string> kernelAir;
        DeviceGlobals globals;
        std::string moduleText;
        auto sameLayout = [](const DeviceGlobals &a, const DeviceGlobals &b) {
            if (a.vars.size() != b.vars.size() || a.relocs.size() != b.relocs.size() || a.init != b.init ||
                a.constStart != b.constStart || a.constEnd != b.constEnd)
                return false;
            for (size_t i = 0; i < a.vars.size(); i++)
                if (a.vars[i].name != b.vars[i].name || a.vars[i].offset != b.vars[i].offset ||
                    a.vars[i].size != b.vars[i].size)
                    return false;
            for (size_t i = 0; i < a.relocs.size(); i++)
                if (a.relocs[i].at != b.relocs[i].at || a.relocs[i].size != b.relocs[i].size ||
                    a.relocs[i].addend != b.relocs[i].addend || a.relocs[i].mask != b.relocs[i].mask)
                    return false;
            return true;
        };
        for (size_t first = 0; first == 0 || first < kernelNames.size(); first += perPass)
        {
            std::unique_ptr<Module> piece;
            Module *pm = main.get();
            if (!onePass)
            {
                ValueToValueMapTy vmap;
                piece = CloneModule(*main, vmap);
                std::set<std::string> keep(kernelNames.begin() + first,
                                           kernelNames.begin() + std::min(first + perPass, kernelNames.size()));
                std::vector<Function *> drop;
                for (Function &f : *piece)
                    if (!f.isDeclaration() && f.getCallingConv() == CallingConv::AMDGPU_KERNEL &&
                        !keep.count(f.getName().str()))
                        drop.push_back(&f);
                for (Function *f : drop)
                {
                    f->replaceAllUsesWith(PoisonValue::get(f->getType()));
                    f->eraseFromParent();
                }
                pm = piece.get();
            }
            std::vector<KernelInfo> passKernels;
            DeviceGlobals passGlobals;
            lowerModuleToAir(*pm, passKernels, passGlobals);
            lap("lower");
            std::string verifyErrors;
            raw_string_ostream vos(verifyErrors);
            if (verifyModule(*pm, &vos))
            {
                std::string ir;
                raw_string_ostream irs(ir);
                pm->print(irs, nullptr);
                fail("AIR module failed verification: " + vos.str() + "\n" + irs.str());
            }
            if (input->want_text)
            {
                raw_string_ostream irs(moduleText);
                pm->print(irs, nullptr);
            }
            if (first == 0)
                globals = std::move(passGlobals);
            else if (!sameLayout(globals, passGlobals))
            {
                auto list = [](const DeviceGlobals &g) {
                    std::string r;
                    for (auto &v : g.vars)
                        r += " " + v.name + "@" + std::to_string(v.offset) + "+" + std::to_string(v.size);
                    return r + " (" + std::to_string(g.relocs.size()) + " relocations)";
                };
                fail("device globals laid out differently in the lowering passes of one module (set "
                     "ZLUDA_AIR_KERNELS_PER_PASS to the module's kernel count): first pass" +
                     list(globals) + "; pass at kernel " + std::to_string(first) + list(passGlobals));
            }
            for (KernelInfo &k : passKernels)
            {
                kernelAir.push_back(writeBitcode(*extractKernel(*pm, k.name)));
                kernels.push_back(std::move(k));
            }
            lap("write-kernels");
        }
        if (input->want_text)
            output->module_text = dupString(moduleText);
        output->kernel_count = kernels.size();
        output->kernels = (ZludaAirKernel *)calloc(kernels.size() ? kernels.size() : 1, sizeof(ZludaAirKernel));
        for (size_t i = 0; i < kernels.size(); i++)
        {
            ZludaAirKernel &k = output->kernels[i];
            k.name = dupString(kernels[i].name);
            k.param_count = kernels[i].params.size();
            k.param_offsets = (uint64_t *)calloc(k.param_count + 1, sizeof(uint64_t));
            k.param_sizes = (uint64_t *)calloc(k.param_count + 1, sizeof(uint64_t));
            for (size_t p = 0; p < k.param_count; p++)
            {
                k.param_offsets[p] = kernels[i].params[p].offset;
                k.param_sizes[p] = kernels[i].params[p].size;
            }
            k.params_size = kernels[i].paramsSize;
            k.dynamic_shared = kernels[i].dynamicShared;
            k.static_shared = kernels[i].staticShared;
            k.spill_offset = kernels[i].spillOffset;
            k.spill_bytes = kernels[i].spillBytes;
            k.globals_param_offset = kernels[i].globalsParamOffset;
            k.dyn_smem_param_offset = kernels[i].dynSmemParamOffset;
            k.percta_param_offset = kernels[i].perCtaParamOffset;
            k.percta_bytes = kernels[i].perCtaBytes;
            for (int d = 0; d < 3; d++)
                k.cluster[d] = kernels[i].cluster[d];
            const std::string &bc = kernelAir[i];
            k.air_len = bc.size();
            k.air = (uint8_t *)malloc(bc.size());
            memcpy(k.air, bc.data(), bc.size());
        }
        output->global_count = globals.vars.size();
        output->globals = (ZludaAirGlobal *)calloc(globals.vars.size() + 1, sizeof(ZludaAirGlobal));
        for (size_t i = 0; i < globals.vars.size(); i++)
            output->globals[i] = {dupString(globals.vars[i].name), globals.vars[i].offset, globals.vars[i].size};
        output->reloc_count = globals.relocs.size();
        output->relocs = (ZludaAirReloc *)calloc(globals.relocs.size() + 1, sizeof(ZludaAirReloc));
        for (size_t i = 0; i < globals.relocs.size(); i++)
            output->relocs[i] = {globals.relocs[i].at, globals.relocs[i].size, globals.relocs[i].addend,
                                 globals.relocs[i].mask};
        output->globals_size = globals.init.size();
        output->globals_init = (uint8_t *)malloc(globals.init.size() + 1);
        memcpy(output->globals_init, globals.init.data(), globals.init.size());
        return 0;
    }
    catch (const std::exception &e)
    {
        *error = dupString(e.what());
        return 1;
    }
}

extern "C" void zluda_air_free(ZludaAirOutput *output)
{
    for (size_t i = 0; i < output->kernel_count; i++)
    {
        free(output->kernels[i].name);
        free(output->kernels[i].param_offsets);
        free(output->kernels[i].param_sizes);
        free(output->kernels[i].air);
    }
    free(output->kernels);
    for (size_t i = 0; i < output->global_count; i++)
        free(output->globals[i].name);
    free(output->globals);
    free(output->globals_init);
    free(output->relocs);
    free(output->module_text);
    memset(output, 0, sizeof(*output));
}

extern "C" void zluda_air_free_string(char *s) { free(s); }
