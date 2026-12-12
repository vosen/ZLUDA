// Software execution of Metal AIR kernels (Linux test device).
//
// This executor reads AIR the way a Metal driver would: it takes the kernel
// signature from the !air.kernel argument metadata (buffers by location
// index, threadgroup buffers, thread position builtins) and gives the air.*
// intrinsics their Metal Shading Language meaning. It shares no code with the
// AIR producer (cpp/air_lower.cpp), so running ZLUDA's output through it is a
// real consistency check of the generated AIR.
//
// Execution model: the threads of one threadgroup run as OS threads, so
// threadgroup barriers and SIMD-group operations (shuffle, ballot) behave as on
// a GPU with 32-wide SIMD groups. Threadgroups of a dispatch run one after the
// other.
//
// SIMD-group operations follow the SIMT model: an operation is executed by the
// lanes that reach it together, the active lanes. A lane waits at one until
// every lane of its SIMD group has stopped: at a SIMD-group operation, at a
// threadgroup barrier, or at the end of the kernel. The lanes stopped at the
// same operation (the same call site in the JIT-compiled code) then execute
// it with exactly those lanes active, as a GPU runs one side of a divergent
// branch.

#include "sw_exec.h"

#include "../cpp/metallib.h"

#include <llvm/Bitcode/BitcodeReader.h>
#include <llvm/ExecutionEngine/Orc/ExecutionUtils.h>
#include <llvm/ExecutionEngine/Orc/JITTargetMachineBuilder.h>
#include <llvm/ExecutionEngine/Orc/LLJIT.h>
#include <llvm/ExecutionEngine/Orc/ThreadSafeModule.h>
#include <llvm/IR/Constants.h>
#include <llvm/IR/IRBuilder.h>
#include <llvm/IR/InstIterator.h>
#include <llvm/IR/Instructions.h>
#include <llvm/IR/Intrinsics.h>
#include <llvm/IR/LLVMContext.h>
#include <llvm/IR/Module.h>
#include <llvm/IR/ReplaceConstant.h>
#include <llvm/IR/Verifier.h>
#include <llvm/Passes/PassBuilder.h>
#include <llvm/Support/MemoryBuffer.h>
#include <llvm/Support/TargetSelect.h>
#include <llvm/Support/CommandLine.h>
#include <llvm/Support/raw_ostream.h>

#include <cmath>
#include <condition_variable>
#include <cstring>
#include <functional>
#include <map>
#include <mutex>
#include <thread>
#if defined(__x86_64__) || defined(__i386__)
#include <xmmintrin.h>
#endif

using namespace llvm;

namespace zsw
{

// ---------------------------------------------------------------------------
// Synchronization primitives for one threadgroup
// ---------------------------------------------------------------------------
namespace
{

// Barrier whose participant count shrinks when threads exit the kernel
struct DynBarrier
{
    std::mutex m;
    std::condition_variable cv;
    unsigned expected = 0;
    unsigned arrived = 0;
    uint64_t generation = 0;

    void reset(unsigned n)
    {
        std::lock_guard<std::mutex> l(m);
        expected = n;
        arrived = 0;
    }
    std::function<void()> onRelease; // with m held, before the waiting threads resume
    void releaseLocked()
    {
        if (onRelease)
            onRelease();
        arrived = 0;
        generation++;
        cv.notify_all();
    }
    void arriveAndWait()
    {
        std::unique_lock<std::mutex> l(m);
        uint64_t gen = generation;
        if (++arrived >= expected)
        {
            releaseLocked();
            return;
        }
        cv.wait(l, [&] { return generation != gen; });
    }
    void drop()
    {
        std::lock_guard<std::mutex> l(m);
        expected--;
        if (expected > 0 && arrived >= expected)
            releaseLocked();
    }
};

constexpr unsigned SIMD_WIDTH = 32;

// SIMD-group operations of one SIMD group (see the execution model above)
struct SimdGroup
{
    enum : uint8_t
    {
        RUNNING,
        AT_OP,      // waiting at a SIMD-group operation
        AT_BARRIER, // waiting at a threadgroup barrier
        EXITED
    };
    enum : uint32_t
    {
        OP_BARRIER,
        OP_BALLOT,
        OP_SHUFFLE
    };
    std::mutex m;
    std::condition_variable cv;
    unsigned size = 0;
    uint8_t state[SIMD_WIDTH];
    uintptr_t site[SIMD_WIDTH];
    uint32_t op[SIMD_WIDTH], value[SIMD_WIDTH], arg[SIMD_WIDTH];
    uint64_t result[SIMD_WIDTH];
    uint64_t done[SIMD_WIDTH];

    void reset()
    {
        std::lock_guard<std::mutex> l(m);
        for (unsigned i = 0; i < size; i++)
            state[i] = RUNNING;
    }
    // with m held: once no lane runs, execute the waiting operation earliest in the code with every lane waiting
    // at it active. (Scheduling the lowest program counter first reconverges structured control flow: lanes that
    // reached the join of a branch, or left a loop, wait there for the lanes still inside.)
    void tryExecute()
    {
        int first = -1;
        for (unsigned i = 0; i < size; i++)
        {
            if (state[i] == RUNNING)
                return;
            if (state[i] == AT_OP && (first < 0 || site[i] < site[first]))
                first = int(i);
        }
        if (first < 0)
            return;
        uint64_t active = 0, ballot = 0;
        for (unsigned i = 0; i < size; i++)
            if (state[i] == AT_OP && site[i] == site[first] && op[i] == op[first])
            {
                active |= uint64_t(1) << i;
                if (value[i])
                    ballot |= uint64_t(1) << i;
            }
        for (unsigned i = 0; i < size; i++)
            if ((active >> i) & 1)
            {
                if (op[i] == OP_BALLOT)
                    result[i] = ballot;
                else if (op[i] == OP_SHUFFLE)
                    // (from an inactive or nonexistent lane Metal leaves the value undefined: the lane's own)
                    result[i] = (arg[i] < SIMD_WIDTH && ((active >> arg[i]) & 1)) ? value[arg[i]] : value[i];
                else
                    result[i] = 0;
                state[i] = RUNNING;
                done[i]++;
            }
        cv.notify_all();
    }
    uint64_t execute(unsigned lane, uint32_t o, uintptr_t callSite, uint32_t v, uint32_t a)
    {
        std::unique_lock<std::mutex> l(m);
        state[lane] = AT_OP;
        op[lane] = o;
        site[lane] = callSite;
        value[lane] = v;
        arg[lane] = a;
        uint64_t n = done[lane];
        tryExecute();
        cv.wait(l, [&] { return done[lane] != n; });
        return result[lane];
    }
    void stop(unsigned lane, uint8_t s)
    {
        std::lock_guard<std::mutex> l(m);
        state[lane] = s;
        tryExecute();
    }
    // with the threadgroup barrier's lock held, at its release: its lanes run again
    void resumeFromBarrier()
    {
        std::lock_guard<std::mutex> l(m);
        for (unsigned i = 0; i < size; i++)
            if (state[i] == AT_BARRIER)
                state[i] = RUNNING;
    }
};

struct GroupState
{
    DynBarrier tgBarrier;
    std::vector<std::unique_ptr<SimdGroup>> simds;
};

struct ThreadContext
{
    GroupState *group;
    SimdGroup *simd;
    unsigned lane;
};

thread_local ThreadContext t_ctx;

} // namespace
} // namespace zsw

using namespace zsw;

// Host functions the JIT-compiled AIR calls into
extern "C"
{
    // (site: the call site of the SIMD-group operation in the kernel, see splitSimdCallSites)
    void zsw_tg_barrier()
    {
        t_ctx.simd->stop(t_ctx.lane, SimdGroup::AT_BARRIER);
        t_ctx.group->tgBarrier.arriveAndWait();
    }
    void zsw_simd_barrier(uint64_t site) { t_ctx.simd->execute(t_ctx.lane, SimdGroup::OP_BARRIER, site, 0, 0); }
    uint32_t zsw_simd_shuffle(uint32_t value, uint32_t srcLane, uint64_t site)
    {
        return uint32_t(t_ctx.simd->execute(t_ctx.lane, SimdGroup::OP_SHUFFLE, site, value, srcLane));
    }
    uint64_t zsw_simd_ballot(uint32_t predicate, uint64_t site)
    {
        return t_ctx.simd->execute(t_ctx.lane, SimdGroup::OP_BALLOT, site, predicate != 0, 0);
    }
    float zsw_tanhf(float x) { return std::tanh(x); }
    double zsw_tanh(double x) { return std::tanh(x); }
    // conversions to bfloat (LLVM's libcalls on a host without AVX512-BF16 in the JIT, see jit()): round to nearest
    // even, subnormals kept, in integer arithmetic (the threads may run with flush-to-zero / denormals-are-zero)
    static uint16_t zsw_round_bf16(uint32_t sign, uint64_t mant, int lsb) // |x| = mant * 2^lsb
    {
        if (mant == 0)
            return (uint16_t)(sign << 15);
        int lead = lsb + 63 - __builtin_clzll(mant); // exponent of the leading bit
        int t = lead < -126 ? -126 : lead;           // exponent of the result's leading bit position
        int k = (t - 7) - lsb;                       // bits below the result's last place
        uint64_t q;
        if (k <= 0)
            q = mant << -k;
        else if (k >= 64)
            q = 0;
        else
        {
            q = mant >> k;
            uint64_t rem = mant & ((1ull << k) - 1), half = 1ull << (k - 1);
            if (rem > half || (rem == half && (q & 1)))
                q++;
        }
        if (q == 256)
        {
            q = 128;
            t++;
        }
        if (t > 127)
            return (uint16_t)((sign << 15) | 0x7F80);
        if (q < 128)
            return (uint16_t)((sign << 15) | q);
        return (uint16_t)((sign << 15) | ((uint32_t)(t + 127) << 7) | (q - 128));
    }
    __bf16 zsw_truncsfbf2(float x)
    {
        uint32_t u;
        memcpy(&u, &x, 4);
        uint32_t sign = u >> 31, e = (u >> 23) & 255, m = u & 0x7FFFFF;
        uint16_t r;
        if (e == 255)
            r = (uint16_t)((sign << 15) | 0x7F80 | (m ? 0x40 | (m >> 16) : 0));
        else
            r = zsw_round_bf16(sign, e ? (m | 0x800000) : m, (e ? (int)e : 1) - 150);
        return __builtin_bit_cast(__bf16, r);
    }
    __bf16 zsw_truncdfbf2(double x)
    {
        uint64_t u;
        memcpy(&u, &x, 8);
        uint32_t sign = (uint32_t)(u >> 63), e = (uint32_t)(u >> 52) & 2047;
        uint64_t m = u & ((1ull << 52) - 1);
        uint16_t r;
        if (e == 2047)
            r = (uint16_t)((sign << 15) | 0x7F80 | (m ? 0x40 | (uint32_t)(m >> 45) : 0));
        else
            r = zsw_round_bf16(sign, e ? (m | (1ull << 52)) : m, (e ? (int)e : 1) - 1075);
        return __builtin_bit_cast(__bf16, r);
    }
}

namespace zsw
{

// ---------------------------------------------------------------------------
// metallib parsing
// ---------------------------------------------------------------------------
bool parseLibrary(const void *data, size_t len, std::vector<LibraryFunction> &out, std::string &error)
{
    ZludaMetallibEntry *entries = nullptr;
    size_t count = 0;
    char *err = nullptr;
    if (zluda_metallib_read((const uint8_t *)data, len, &entries, &count, &err) != 0)
    {
        error = err ? err : "metallib parse error";
        free(err);
        return false;
    }
    for (size_t i = 0; i < count; i++)
        out.push_back({entries[i].name, std::vector<uint8_t>(entries[i].air, entries[i].air + entries[i].air_len)});
    zluda_metallib_free_entries(entries, count);
    return true;
}

namespace
{

[[noreturn]] void fail(const Twine &msg) { throw std::runtime_error(msg.str()); }

// --- address spaces -> host (everything is a plain pointer on the CPU) ---
Type *flatType(Type *t)
{
    if (auto *pt = dyn_cast<PointerType>(t))
        return pt->getAddressSpace() == 0 ? t : PointerType::get(t->getContext(), 0);
    if (auto *vt = dyn_cast<VectorType>(t))
        return VectorType::get(flatType(vt->getElementType()), vt->getElementCount());
    if (auto *at = dyn_cast<ArrayType>(t))
        return ArrayType::get(flatType(at->getElementType()), at->getNumElements());
    if (auto *st = dyn_cast<StructType>(t))
    {
        if (!st->isLiteral())
            return t;
        SmallVector<Type *, 8> e;
        for (Type *x : st->elements())
            e.push_back(flatType(x));
        return StructType::get(t->getContext(), e, st->isPacked());
    }
    if (auto *ft = dyn_cast<FunctionType>(t))
    {
        SmallVector<Type *, 8> p;
        for (Type *x : ft->params())
            p.push_back(flatType(x));
        return FunctionType::get(flatType(ft->getReturnType()), p, ft->isVarArg());
    }
    return t;
}

void flattenAddressSpaces(Module &m)
{
    LLVMContext &c = m.getContext();
    {
        SmallVector<Constant *, 16> consts;
        for (GlobalVariable &gv : m.globals())
            consts.push_back(&gv);
        for (Function &f : m)
            consts.push_back(&f);
        convertUsersOfConstantsToInstructions(consts);
    }
    std::vector<Function *> fns;
    for (Function &f : m)
        fns.push_back(&f);
    std::map<Function *, Function *> repl;
    for (Function *f : fns)
    {
        auto *nft = cast<FunctionType>(flatType(f->getFunctionType()));
        if (nft == f->getFunctionType())
            continue;
        Function *nf = Function::Create(nft, f->getLinkage(), 0, "", &m);
        nf->copyAttributesFrom(f);
        nf->takeName(f);
        nf->splice(nf->end(), f);
        for (unsigned i = 0; i < f->arg_size(); i++)
        {
            nf->getArg(i)->takeName(f->getArg(i));
            f->getArg(i)->mutateType(nf->getArg(i)->getType());
            f->getArg(i)->replaceAllUsesWith(nf->getArg(i));
        }
        repl[f] = nf;
    }
    for (GlobalVariable &gv : m.globals())
        gv.mutateType(PointerType::get(c, 0));
    for (Function &f : m)
        for (Instruction &i : instructions(f))
        {
            for (Use &u : i.operands())
            {
                auto *k = dyn_cast<Constant>(u.get());
                if (!k)
                    continue;
                if (auto *of = dyn_cast<Function>(k))
                {
                    if (repl.count(of))
                        u.set(repl[of]);
                    continue;
                }
                if (isa<GlobalValue>(k))
                    continue;
                Type *nt = flatType(k->getType());
                if (nt == k->getType())
                    continue;
                if (isa<PoisonValue>(k))
                    u.set(PoisonValue::get(nt));
                else if (isa<UndefValue>(k))
                    u.set(UndefValue::get(nt));
                else if (k->isNullValue())
                    u.set(Constant::getNullValue(nt));
                else
                    fail("unsupported pointer constant in AIR");
            }
            i.mutateType(flatType(i.getType()));
            if (auto *cb = dyn_cast<CallBase>(&i))
                cb->mutateFunctionType(cast<FunctionType>(flatType(cb->getFunctionType())));
            if (auto *ai = dyn_cast<AllocaInst>(&i))
                ai->setAllocatedType(flatType(ai->getAllocatedType()));
        }
    for (auto &[of, nf] : repl)
    {
        if (!of->use_empty())
        {
            of->mutateType(nf->getType());
            of->replaceAllUsesWith(nf);
        }
        of->eraseFromParent();
    }
    for (Function &f : m)
    {
        SmallVector<Instruction *, 8> dead;
        for (Instruction &i : instructions(f))
            if (auto *asc = dyn_cast<AddrSpaceCastInst>(&i))
            {
                asc->replaceAllUsesWith(asc->getOperand(0));
                dead.push_back(asc);
            }
        for (auto *i : dead)
            i->eraseFromParent();
    }
    std::vector<Function *> intr;
    for (Function &f : m)
        if (f.isIntrinsic())
            intr.push_back(&f);
    for (Function *f : intr)
        if (auto nf = Intrinsic::remangleIntrinsicFunction(f))
        {
            f->replaceAllUsesWith(*nf);
            f->eraseFromParent();
        }
}

SmallVector<StringRef, 8> splitName(StringRef name)
{
    SmallVector<StringRef, 8> parts;
    name.split(parts, '.');
    return parts;
}

// Gives an air.* declaration a host implementation
// SIMD-group operations are told apart by their call site: every call of one gets its own copy of the air.*
// function, named NAME.zsw.site.N, N numbering the calls in the order of the code (the lanes waiting at the same copy
// execute it together, the earliest in the code first: see SimdGroup::tryExecute)
static bool isSimdOp(StringRef n)
{
    return n == "air.simdgroup.barrier" || n.starts_with("air.simd_shuffle.") || n.starts_with("air.simd_ballot.");
}
static uint64_t simdSite(const Function &f)
{
    size_t at = f.getName().rfind(".zsw.site.");
    uint64_t n = 0;
    if (at != StringRef::npos)
        f.getName().substr(at + 10).getAsInteger(10, n);
    return n;
}
static StringRef simdBaseName(StringRef n)
{
    size_t at = n.rfind(".zsw.site.");
    return at == StringRef::npos ? n : n.substr(0, at);
}
static void splitSimdCallSites(Module &m)
{
    std::vector<CallInst *> calls;
    for (Function &f : m)
        for (Instruction &i : instructions(f))
            if (auto *ci = dyn_cast<CallInst>(&i))
                if (Function *callee = ci->getCalledFunction())
                    if (callee->isDeclaration() && isSimdOp(callee->getName()))
                        calls.push_back(ci);
    uint64_t site = 0;
    for (CallInst *ci : calls)
    {
        Function *f = ci->getCalledFunction();
        Function *copy = Function::Create(f->getFunctionType(), GlobalValue::ExternalLinkage,
                                          f->getName() + ".zsw.site." + Twine(++site), &m);
        copy->copyAttributesFrom(f);
        ci->setCalledFunction(copy);
    }
}

void defineAirFunction(Function &f)
{
    Module &m = *f.getParent();
    LLVMContext &c = m.getContext();
    StringRef name = simdBaseName(f.getName());
    auto parts = splitName(name);
    BasicBlock *bb = BasicBlock::Create(c, "entry", &f);
    IRBuilder<> b(bb);
    Type *rt = f.getReturnType();
    auto arg = [&](unsigned i) -> Value * { return f.getArg(i); };
    auto host = [&](const char *fname, Type *ret, ArrayRef<Type *> params) {
        return m.getOrInsertFunction(fname, FunctionType::get(ret, params, false));
    };
    auto ret = [&](Value *v) {
        if (rt->isVoidTy())
            b.CreateRetVoid();
        else
            b.CreateRet(v);
    };
    auto unary = [&](Intrinsic::ID id) { ret(b.CreateUnaryIntrinsic(id, arg(0))); };
    auto binary = [&](Intrinsic::ID id) { ret(b.CreateBinaryIntrinsic(id, arg(0), arg(1))); };
    f.setLinkage(GlobalValue::InternalLinkage);
    f.addFnAttr(Attribute::AlwaysInline);

    if (name == "air.wg.barrier")
    {
        b.CreateCall(host("zsw_tg_barrier", b.getVoidTy(), {}));
        return ret(nullptr);
    }
    if (name == "air.simdgroup.barrier")
    {
        b.CreateCall(host("zsw_simd_barrier", b.getVoidTy(), {b.getInt64Ty()}), {b.getInt64(simdSite(f))});
        return ret(nullptr);
    }
    if (name.starts_with("air.simd_shuffle."))
    {
        // simd_shuffle(value, ushort lane)
        Type *t = rt;
        unsigned bits = t->getPrimitiveSizeInBits();
        if (bits > 32)
            fail("unsupported simd_shuffle type in " + name);
        Value *v = b.CreateBitCast(arg(0), b.getIntNTy(bits));
        v = b.CreateZExt(v, b.getInt32Ty());
        Value *lane = b.CreateZExt(arg(1), b.getInt32Ty());
        Value *r = b.CreateCall(host("zsw_simd_shuffle", b.getInt32Ty(), {b.getInt32Ty(), b.getInt32Ty(), b.getInt64Ty()}),
                                {v, lane, b.getInt64(simdSite(f))});
        r = b.CreateTrunc(r, b.getIntNTy(bits));
        return ret(b.CreateBitCast(r, t));
    }
    if (name.starts_with("air.simd_ballot."))
    {
        Value *p = b.CreateZExt(arg(0), b.getInt32Ty());
        Value *r = b.CreateCall(host("zsw_simd_ballot", b.getInt64Ty(), {b.getInt32Ty(), b.getInt64Ty()}),
                                {p, b.getInt64(simdSite(f))});
        return ret(b.CreateZExtOrTrunc(r, rt));
    }
    if (name == "air.atomic.fence")
    {
        b.CreateFence(AtomicOrdering::SequentiallyConsistent);
        return ret(nullptr);
    }
    if (name.starts_with("air.atomic.") && parts.size() >= 4)
    {
        // air.atomic.<global|local>.<op>[.<s|u>|.weak].<type>
        StringRef op = parts[3];
        bool isSigned = parts.size() > 5 && parts[4] == "s";
        Value *ptr = arg(0);
        if (op == "load")
        {
            LoadInst *l = b.CreateLoad(rt, ptr);
            l->setAtomic(AtomicOrdering::Monotonic);
            l->setAlignment(Align(rt->getPrimitiveSizeInBits() / 8));
            return ret(l);
        }
        if (op == "store")
        {
            Type *vt = arg(1)->getType();
            StoreInst *s = b.CreateStore(arg(1), ptr);
            s->setAtomic(AtomicOrdering::Monotonic);
            s->setAlignment(Align(vt->getPrimitiveSizeInBits() / 8));
            return ret(nullptr);
        }
        if (op == "cmpxchg")
        {
            // (ptr object, ptr expected, T desired, order_s, order_f, scope, volatile) -> i1
            Type *t = arg(2)->getType();
            Value *expected = b.CreateLoad(t, arg(1));
            auto *cx = b.CreateAtomicCmpXchg(ptr, expected, arg(2), MaybeAlign(), AtomicOrdering::Monotonic,
                                             AtomicOrdering::Monotonic);
            b.CreateStore(b.CreateExtractValue(cx, 0), arg(1));
            return ret(b.CreateExtractValue(cx, 1));
        }
        AtomicRMWInst::BinOp bop;
        bool fp = rt->isFloatingPointTy();
        if (fp && rt->isFloatTy() && (op == "add" || op == "sub"))
        {
            // the hardware's binary32 atomic add flushes subnormal operands and results (air_lower relies on it for
            // PTX's atom / red .global.add.f32, PTX ISA 9.7.15.5): a compare-exchange loop flushing explicitly,
            // whatever the threads' floating-point mode
            Type *i32 = b.getInt32Ty();
            auto flush = [&](Value *bits) {
                Value *sub = b.CreateICmpEQ(b.CreateAnd(bits, b.getInt32(0x7F800000)), b.getInt32(0));
                return b.CreateSelect(sub, b.CreateAnd(bits, b.getInt32(0x80000000u)), bits);
            };
            Value *y = b.CreateBitCast(flush(b.CreateBitCast(arg(1), i32)), rt);
            LoadInst *init = b.CreateLoad(i32, ptr);
            init->setAtomic(AtomicOrdering::Monotonic);
            init->setAlignment(Align(4));
            BasicBlock *loop = BasicBlock::Create(c, "loop", &f), *done = BasicBlock::Create(c, "done", &f);
            b.CreateBr(loop);
            b.SetInsertPoint(loop);
            PHINode *old = b.CreatePHI(i32, 2);
            old->addIncoming(init, bb);
            Value *x = b.CreateBitCast(flush(old), rt);
            Value *r = flush(b.CreateBitCast(op == "add" ? b.CreateFAdd(x, y) : b.CreateFSub(x, y), i32));
            auto *cx = b.CreateAtomicCmpXchg(ptr, old, r, MaybeAlign(4), AtomicOrdering::Monotonic,
                                             AtomicOrdering::Monotonic);
            old->addIncoming(b.CreateExtractValue(cx, 0), loop);
            b.CreateCondBr(b.CreateExtractValue(cx, 1), done, loop);
            b.SetInsertPoint(done);
            return ret(b.CreateBitCast(old, rt));
        }
        if (op == "add")
            bop = fp ? AtomicRMWInst::FAdd : AtomicRMWInst::Add;
        else if (op == "sub")
            bop = fp ? AtomicRMWInst::FSub : AtomicRMWInst::Sub;
        else if (op == "and")
            bop = AtomicRMWInst::And;
        else if (op == "or")
            bop = AtomicRMWInst::Or;
        else if (op == "xor")
            bop = AtomicRMWInst::Xor;
        else if (op == "xchg")
            bop = AtomicRMWInst::Xchg;
        else if (op == "min")
            bop = fp ? AtomicRMWInst::FMin : (isSigned ? AtomicRMWInst::Min : AtomicRMWInst::UMin);
        else if (op == "max")
            bop = fp ? AtomicRMWInst::FMax : (isSigned ? AtomicRMWInst::Max : AtomicRMWInst::UMax);
        else
            fail("unsupported AIR atomic: " + name);
        return ret(b.CreateAtomicRMW(bop, ptr, arg(1), MaybeAlign(), AtomicOrdering::Monotonic));
    }
    if (parts.size() >= 3)
    {
        StringRef base = parts[1];
        bool isSigned = parts.size() >= 4 && parts[2] == "s";
        if (base == "fma")
            return ret(b.CreateIntrinsic(Intrinsic::fma, {rt}, {arg(0), arg(1), arg(2)}));
        if (base == "fabs")
        {
            // fabs clears the sign bit; on 16-bit formats as an integer operation (the host's half / bfloat
            // arithmetic goes through binary32 conversions that need not keep subnormals)
            if (rt->getScalarSizeInBits() == 16)
            {
                Type *it = rt->getWithNewType(b.getInt16Ty());
                return ret(b.CreateBitCast(b.CreateAnd(b.CreateBitCast(arg(0), it), ConstantInt::get(it, 0x7FFF)), rt));
            }
            return unary(Intrinsic::fabs);
        }
        if (base == "sqrt" || base == "fast_sqrt")
            return unary(Intrinsic::sqrt);
        if (base == "rsqrt" || base == "fast_rsqrt")
            return ret(b.CreateFDiv(ConstantFP::get(rt, 1.0), b.CreateUnaryIntrinsic(Intrinsic::sqrt, arg(0))));
        if (base == "exp2" || base == "fast_exp2")
            return unary(Intrinsic::exp2);
        if (base == "log2" || base == "fast_log2")
            return unary(Intrinsic::log2);
        if (base == "exp" || base == "fast_exp")
            return unary(Intrinsic::exp);
        if (base == "log" || base == "fast_log")
            return unary(Intrinsic::log);
        if (base == "log10" || base == "fast_log10")
            return unary(Intrinsic::log10);
        if (base == "sin" || base == "fast_sin")
            return unary(Intrinsic::sin);
        if (base == "cos" || base == "fast_cos")
            return unary(Intrinsic::cos);
        if (base == "pow" || base == "fast_pow")
            return binary(Intrinsic::pow);
        if (base == "floor")
            return unary(Intrinsic::floor);
        if (base == "ceil")
            return unary(Intrinsic::ceil);
        if (base == "trunc")
            return unary(Intrinsic::trunc);
        if (base == "rint")
            return unary(Intrinsic::rint);
        if (base == "round")
            return unary(Intrinsic::round);
        if (base == "fmin" || base == "fast_fmin")
            return binary(Intrinsic::minnum);
        if (base == "fmax" || base == "fast_fmax")
            return binary(Intrinsic::maxnum);
        if (base == "copysign")
            return binary(Intrinsic::copysign);
        if ((base == "tanh" || base == "fast_tanh") && rt->isFloatingPointTy())
        {
            Value *x = b.CreateFPCast(arg(0), b.getDoubleTy());
            Value *r = b.CreateCall(host("zsw_tanh", b.getDoubleTy(), {b.getDoubleTy()}), {x});
            return ret(b.CreateFPCast(r, rt));
        }
        if (base == "popcount")
            return unary(Intrinsic::ctpop);
        if (base == "clz")
            return ret(b.CreateBinaryIntrinsic(Intrinsic::ctlz, arg(0), b.getFalse()));
        if (base == "ctz")
            return ret(b.CreateBinaryIntrinsic(Intrinsic::cttz, arg(0), b.getFalse()));
        if (base == "reverse_bits")
            return unary(Intrinsic::bitreverse);
        if (base == "min")
            return binary(isSigned ? Intrinsic::smin : Intrinsic::umin);
        if (base == "max")
            return binary(isSigned ? Intrinsic::smax : Intrinsic::umax);
        if (base == "abs")
            return ret(b.CreateBinaryIntrinsic(Intrinsic::abs, arg(0), b.getFalse()));
        if (base == "add_sat")
            return binary(isSigned ? Intrinsic::sadd_sat : Intrinsic::uadd_sat);
        if (base == "sub_sat")
            return binary(isSigned ? Intrinsic::ssub_sat : Intrinsic::usub_sat);
    }
    fail("the software Metal device does not implement AIR intrinsic " + name);
}

// Builtin slots in the per-thread array passed to the entry trampoline
enum BuiltinSlot : unsigned
{
    TID = 0,         // thread_position_in_threadgroup (3)
    CTAID = 3,       // threadgroup_position_in_grid (3)
    NTID = 6,        // threads_per_threadgroup (3)
    NCTAID = 9,      // threadgroups_per_grid (3)
    GID = 12,        // thread_position_in_grid (3)
    GRID = 15,       // threads_per_grid (3)
    LANE = 18,       // thread_index_in_simdgroup
    SIMD_INDEX = 19, // simdgroup_index_in_threadgroup
    FLAT_TID = 20,   // thread_index_in_threadgroup
    SIMD_WIDTH_SLOT = 21,
    SIMD_COUNT = 22,
    BUILTIN_SLOTS = 23
};

struct ArgBinding
{
    enum Kind
    {
        Buffer,
        Threadgroup,
        Builtin
    } kind;
    unsigned index; // location index or builtin slot
};

std::string mdString(const MDOperand &op)
{
    if (auto *s = dyn_cast<MDString>(op.get()))
        return s->getString().str();
    return "";
}

} // namespace

struct CompiledKernel
{
    std::string name;
    void (*entry)(void **bindings, const uint32_t *builtins) = nullptr;
    uint64_t staticThreadgroup = 0;
    // !air.compile_options has air.compile.denorms_disable: binary32 subnormal operands and results of
    // arithmetic are flushed to zero (the threads run with the host's flush-to-zero / denormals-are-zero)
    bool flushDenormals = false;
};

namespace
{
std::mutex g_jitMutex;
std::unique_ptr<orc::LLJIT> g_jit;
unsigned g_kernelCounter = 0;

orc::LLJIT &jit()
{
    if (!g_jit)
    {
        InitializeNativeTarget();
        InitializeNativeTargetAsmPrinter();
        // X86 domain reassignment (AVX-512 hosts) is quadratic in practice on the large straight-line kernels of
        // the strict texture sampler: minutes for one tex.grad / tex.level; the code is as good without it
        {
            auto &opts = cl::getRegisteredOptions();
            auto it = opts.find("disable-x86-domain-reassignment");
            if (it != opts.end())
                static_cast<cl::opt<bool> *>(it->second)->setValue(true);
        }
        // binary32 -> bfloat conversions keep subnormals (the device's bfloat arithmetic is binary32 arithmetic and
        // a conversion; PTX's .bf16 instructions keep subnormals): not the AVX512-BF16 / AVX-NE-CONVERT
        // instructions, which treat subnormal sources as zero and flush subnormal results whatever MXCSR says
        auto host = orc::JITTargetMachineBuilder::detectHost();
        if (!host)
            fail(toString(host.takeError()));
        host->getFeatures().AddFeature("avx512bf16", false);
        host->getFeatures().AddFeature("avxneconvert", false);
        auto j = orc::LLJITBuilder().setJITTargetMachineBuilder(std::move(*host)).create();
        if (!j)
            fail("cannot create LLJIT: " + toString(j.takeError()));
        g_jit = std::move(*j);
    }
    return *g_jit;
}
} // namespace

std::shared_ptr<CompiledKernel> compileKernel(const LibraryFunction &fn, std::string &error)
{
    try
    {
        std::lock_guard<std::mutex> lock(g_jitMutex);
        orc::LLJIT &J = jit();
        auto tsc = std::make_unique<LLVMContext>();
        LLVMContext &c = *tsc;
        auto buf = MemoryBuffer::getMemBuffer(StringRef((const char *)fn.air.data(), fn.air.size()), fn.name, false);
        auto parsed = parseBitcodeFile(buf->getMemBufferRef(), c);
        if (!parsed)
            fail("invalid AIR bitcode: " + toString(parsed.takeError()));
        std::unique_ptr<Module> m = std::move(*parsed);
        if (!StringRef(m->getTargetTriple()).starts_with("air64"))
            fail("not an AIR module (triple " + m->getTargetTriple() + ")");

        // Kernel signature from !air.kernel
        NamedMDNode *kernels = m->getNamedMetadata("air.kernel");
        if (!kernels)
            fail("module has no !air.kernel metadata");
        Function *kernel = nullptr;
        MDNode *argList = nullptr;
        for (MDNode *k : kernels->operands())
        {
            auto *fmd = dyn_cast<ValueAsMetadata>(k->getOperand(0).get());
            if (fmd && fmd->getValue()->getName() == fn.name)
            {
                kernel = cast<Function>(fmd->getValue());
                argList = cast<MDNode>(k->getOperand(2).get());
            }
        }
        if (!kernel)
            fail("kernel " + fn.name + " not found in !air.kernel");
        std::vector<ArgBinding> bindings(kernel->arg_size(), ArgBinding{ArgBinding::Builtin, ~0u});
        static const std::map<std::string, unsigned> builtinSlots = {
            {"air.thread_position_in_threadgroup", TID},
            {"air.threadgroup_position_in_grid", CTAID},
            {"air.threads_per_threadgroup", NTID},
            {"air.threadgroups_per_grid", NCTAID},
            {"air.thread_position_in_grid", GID},
            {"air.threads_per_grid", GRID},
            {"air.thread_index_in_simdgroup", LANE},
            {"air.simdgroup_index_in_threadgroup", SIMD_INDEX},
            {"air.thread_index_in_threadgroup", FLAT_TID},
            {"air.threads_per_simdgroup", SIMD_WIDTH_SLOT},
            {"air.simdgroups_per_threadgroup", SIMD_COUNT},
        };
        for (const MDOperand &op : argList->operands())
        {
            auto *a = cast<MDNode>(op.get());
            unsigned idx = mdconst::extract<ConstantInt>(a->getOperand(0))->getZExtValue();
            std::string kind = mdString(a->getOperand(1));
            if (idx >= bindings.size())
                fail("argument metadata index out of range");
            if (kind == "air.buffer" || kind == "air.threadgroup")
            {
                if (mdString(a->getOperand(2)) != "air.location_index")
                    fail("buffer argument without air.location_index");
                unsigned loc = mdconst::extract<ConstantInt>(a->getOperand(3))->getZExtValue();
                if (loc >= MAX_BUFFERS)
                    fail("buffer location index out of range");
                bindings[idx] = {kind == "air.buffer" ? ArgBinding::Buffer : ArgBinding::Threadgroup, loc};
            }
            else if (builtinSlots.count(kind))
                bindings[idx] = {ArgBinding::Builtin, builtinSlots.at(kind)};
            else
                fail("unsupported kernel argument kind " + kind);
        }
        for (auto &bnd : bindings)
            if (bnd.kind == ArgBinding::Builtin && bnd.index == ~0u)
                fail("kernel argument without metadata");

        auto result = std::make_shared<CompiledKernel>();
        result->name = fn.name;
        if (NamedMDNode *opts = m->getNamedMetadata("air.compile_options"))
            for (MDNode *o : opts->operands())
                if (o->getNumOperands() == 1)
                    if (auto *str = dyn_cast<MDString>(o->getOperand(0).get()))
                        if (str->getString() == "air.compile.denorms_disable")
                            result->flushDenormals = true;
        for (GlobalVariable &gv : m->globals())
            if (gv.getAddressSpace() == 3)
            {
                result->staticThreadgroup += m->getDataLayout().getTypeAllocSize(gv.getValueType());
                if (!gv.hasInitializer() || isa<UndefValue>(gv.getInitializer()))
                    gv.setInitializer(Constant::getNullValue(gv.getValueType()));
            }

        // Host retargeting
        auto jtmb = orc::JITTargetMachineBuilder::detectHost();
        if (!jtmb)
            fail(toString(jtmb.takeError()));
        auto hostDL = jtmb->getDefaultDataLayoutForTarget();
        if (!hostDL)
            fail(toString(hostDL.takeError()));
        flattenAddressSpaces(*m);
        kernel = m->getFunction(fn.name);
        m->setDataLayout(*hostDL);
        m->setTargetTriple(jtmb->getTargetTriple().str());
        splitSimdCallSites(*m);
        std::vector<Function *> airDecls;
        for (Function &f : *m)
            if (f.isDeclaration() && f.getName().starts_with("air.") && !f.use_empty())
                airDecls.push_back(&f);
        for (Function *f : airDecls)
            defineAirFunction(*f);
        for (Function &f : *m)
            if (f.isDeclaration() && !f.isIntrinsic() && !f.use_empty() && !f.getName().starts_with("zsw_"))
                fail("AIR module references unknown external function " + f.getName());

        // Entry trampoline: void entry(void **bindings, const uint32_t *builtins)
        unsigned id = g_kernelCounter++;
        std::string entryName = "zsw_entry_" + std::to_string(id);
        PointerType *ptrTy = PointerType::get(c, 0);
        Function *entry = Function::Create(FunctionType::get(Type::getVoidTy(c), {ptrTy, ptrTy}, false),
                                           GlobalValue::ExternalLinkage, entryName, m.get());
        IRBuilder<> b(BasicBlock::Create(c, "entry", entry));
        SmallVector<Value *, 8> args;
        for (unsigned i = 0; i < kernel->arg_size(); i++)
        {
            Type *t = kernel->getArg(i)->getType();
            const ArgBinding &bnd = bindings[i];
            if (bnd.kind != ArgBinding::Builtin)
            {
                unsigned slot = bnd.index + (bnd.kind == ArgBinding::Threadgroup ? MAX_BUFFERS : 0);
                Value *p = b.CreateLoad(ptrTy, b.CreateConstGEP1_32(ptrTy, entry->getArg(0), slot));
                args.push_back(p);
                continue;
            }
            auto load = [&](unsigned slot) {
                return b.CreateLoad(b.getInt32Ty(), b.CreateConstGEP1_32(b.getInt32Ty(), entry->getArg(1), slot));
            };
            Type *elem = t->isVectorTy() ? cast<VectorType>(t)->getElementType() : t;
            if (!elem->isIntegerTy())
                fail("unsupported builtin argument type");
            if (auto *vt = dyn_cast<FixedVectorType>(t))
            {
                Value *v = PoisonValue::get(vt);
                for (unsigned e = 0; e < vt->getNumElements(); e++)
                    v = b.CreateInsertElement(v, b.CreateZExtOrTrunc(load(bnd.index + e), elem), e);
                args.push_back(v);
            }
            else
                args.push_back(b.CreateZExtOrTrunc(load(bnd.index), t));
        }
        b.CreateCall(kernel, args);
        b.CreateRetVoid();
        kernel->setLinkage(GlobalValue::InternalLinkage);

        std::string verr;
        raw_string_ostream vos(verr);
        if (verifyModule(*m, &vos))
            fail("host module failed verification: " + vos.str());
        {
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
            ModulePassManager mpm = pb.buildPerModuleDefaultPipeline(OptimizationLevel::O2);
            mpm.run(*m, mam);
        }
        // ZLUDA_SW_DUMP=PATH: the optimized host module of each kernel as textual IR (PATH.<id>.ll), for debugging
        if (const char *dump = getenv("ZLUDA_SW_DUMP"))
        {
            std::error_code ec;
            raw_fd_ostream os(std::string(dump) + "." + std::to_string(id) + ".ll", ec);
            if (!ec)
                m->print(os, nullptr);
        }

        orc::JITDylib &jd = J.getExecutionSession().createBareJITDylib("zsw_kernel_" + std::to_string(id));
        orc::SymbolMap host;
        auto def = [&](const char *n, void *p) {
            host[J.mangleAndIntern(n)] = {orc::ExecutorAddr::fromPtr(p), JITSymbolFlags::Exported};
        };
        def("zsw_tg_barrier", (void *)&zsw_tg_barrier);
        def("zsw_simd_barrier", (void *)&zsw_simd_barrier);
        def("zsw_simd_shuffle", (void *)&zsw_simd_shuffle);
        def("zsw_simd_ballot", (void *)&zsw_simd_ballot);
        def("zsw_tanhf", (void *)&zsw_tanhf);
        def("zsw_tanh", (void *)&zsw_tanh);
        def("__truncsfbf2", (void *)&zsw_truncsfbf2);
        def("__truncdfbf2", (void *)&zsw_truncdfbf2);
        if (auto e = jd.define(orc::absoluteSymbols(std::move(host))))
            fail(toString(std::move(e)));
        auto gen = orc::DynamicLibrarySearchGenerator::GetForCurrentProcess(J.getDataLayout().getGlobalPrefix());
        if (!gen)
            fail(toString(gen.takeError()));
        jd.addGenerator(std::move(*gen));
        if (auto e = J.addIRModule(jd, orc::ThreadSafeModule(std::move(m), std::move(tsc))))
            fail(toString(std::move(e)));
        auto sym = J.lookup(jd, entryName);
        if (!sym)
            fail(toString(sym.takeError()));
        result->entry = sym->toPtr<void (*)(void **, const uint32_t *)>();
        return result;
    }
    catch (const std::exception &e)
    {
        error = e.what();
        return nullptr;
    }
}

uint64_t staticThreadgroupMemory(const CompiledKernel &k) { return k.staticThreadgroup; }

bool dispatch(CompiledKernel &k, const DispatchArgs &args, std::string &error)
{
    const uint32_t *tg = args.threadsPerThreadgroup;
    const uint32_t *grid = args.threadgroups;
    uint64_t threads = uint64_t(tg[0]) * tg[1] * tg[2];
    if (threads == 0 || threads > 1024)
    {
        error = "invalid threadgroup size";
        return false;
    }
    uint64_t groups = uint64_t(grid[0]) * grid[1] * grid[2];
    if (groups == 0)
        return true;
    // threadgroup memory buffers (shared by the threads of the group in flight)
    std::vector<std::vector<uint8_t>> tgMemory(MAX_BUFFERS);
    void *bindings[2 * MAX_BUFFERS] = {};
    for (unsigned i = 0; i < MAX_BUFFERS; i++)
    {
        bindings[i] = args.buffers[i];
        if (args.threadgroupLength[i])
        {
            // aligned as a threadgroup window's start (1024 bytes: .shared variables declared .align 1024, the
            // 128-byte swizzle patterns of wgmma / tensor copies, which repeat every 1024 bytes of address)
            tgMemory[i].assign(args.threadgroupLength[i] + 1024, 0);
            bindings[MAX_BUFFERS + i] =
                (void *)(((uintptr_t)tgMemory[i].data() + 1023) & ~(uintptr_t)1023);
        }
    }
    unsigned simdCount = unsigned((threads + SIMD_WIDTH - 1) / SIMD_WIDTH);
    GroupState state;
    for (unsigned s = 0; s < simdCount; s++)
    {
        auto sg = std::make_unique<SimdGroup>();
        sg->size = unsigned(std::min<uint64_t>(SIMD_WIDTH, threads - uint64_t(s) * SIMD_WIDTH));
        state.simds.push_back(std::move(sg));
    }
    // End-of-group barrier: the last thread to arrive re-arms the per-group state
    std::mutex endMutex;
    std::condition_variable endCv;
    unsigned endArrived = 0;
    uint64_t endGeneration = 0;
    state.tgBarrier.onRelease = [&]() {
        for (auto &sg : state.simds)
            sg->resumeFromBarrier();
    };
    auto rearm = [&]() {
        state.tgBarrier.reset(unsigned(threads));
        for (auto &sg : state.simds)
            sg->reset();
    };
    rearm();

    auto worker = [&](unsigned flat) {
        if (k.flushDenormals)
        {
#if defined(__x86_64__) || defined(__i386__)
            _mm_setcsr(_mm_getcsr() | 0x8040); // FTZ (bit 15) and DAZ (bit 6)
#elif defined(__aarch64__)
            uint64_t fpcr;
            __asm__ volatile("mrs %0, fpcr" : "=r"(fpcr));
            fpcr |= 1ull << 24; // FZ: flush subnormal inputs and results
            __asm__ volatile("msr fpcr, %0" : : "r"(fpcr));
#endif
        }
        uint32_t b[BUILTIN_SLOTS] = {};
        b[TID + 0] = flat % tg[0];
        b[TID + 1] = (flat / tg[0]) % tg[1];
        b[TID + 2] = flat / (tg[0] * tg[1]);
        for (int d = 0; d < 3; d++)
        {
            b[NTID + d] = tg[d];
            b[NCTAID + d] = grid[d];
            b[GRID + d] = tg[d] * grid[d];
        }
        b[FLAT_TID] = flat;
        b[LANE] = flat % SIMD_WIDTH;
        b[SIMD_INDEX] = flat / SIMD_WIDTH;
        b[SIMD_WIDTH_SLOT] = SIMD_WIDTH;
        b[SIMD_COUNT] = simdCount;
        SimdGroup *sg = state.simds[flat / SIMD_WIDTH].get();
        t_ctx = ThreadContext{&state, sg, flat % SIMD_WIDTH};
        for (uint64_t g = 0; g < groups; g++)
        {
            b[CTAID + 0] = uint32_t(g % grid[0]);
            b[CTAID + 1] = uint32_t((g / grid[0]) % grid[1]);
            b[CTAID + 2] = uint32_t(g / (uint64_t(grid[0]) * grid[1]));
            for (int d = 0; d < 3; d++)
                b[GID + d] = b[CTAID + d] * tg[d] + b[TID + d];
            k.entry(bindings, b);
            // leave this group's barriers
            sg->stop(t_ctx.lane, SimdGroup::EXITED);
            state.tgBarrier.drop();
            std::unique_lock<std::mutex> l(endMutex);
            uint64_t gen = endGeneration;
            if (++endArrived == threads)
            {
                endArrived = 0;
                rearm();
                endGeneration++;
                endCv.notify_all();
            }
            else
                endCv.wait(l, [&] { return endGeneration != gen; });
        }
    };
    std::vector<std::thread> pool;
    pool.reserve(threads);
    for (unsigned t = 0; t < threads; t++)
        pool.emplace_back(worker, t);
    for (auto &t : pool)
        t.join();
    return true;
}

} // namespace zsw
