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
#include <llvm/IR/PatternMatch.h>
#include <llvm/Passes/PassBuilder.h>
#include <llvm/Support/MemoryBuffer.h>
#include <llvm/Support/TargetSelect.h>
#include <llvm/Support/CommandLine.h>
#include <llvm/Support/raw_ostream.h>

#include <cfenv>
#include <cfloat>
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

#include <sys/mman.h>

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

// One SIMD-group's lanes, each a host thread. A SIMD-group operation (barrier, shuffle, ballot) completes once
// no lane of the group is running: the lanes waiting at the earliest call site in program order take part, the
// others (at another call site, at the threadgroup barrier, or exited) are inactive for it - what a divergent
// SIMD-group does on a GPU, which reconverges at the join of a divergent branch. Requiring every lane deadlocked as soon as one branch of a divergent `if` used one.
struct SimdGroup
{
    enum State : uint8_t
    {
        Running,
        AtOp,
        Blocked,
        Exited
    };
    enum Op : uint8_t
    {
        OpBarrier,
        OpShuffle,
        OpBallot,
        OpReduce // arg: the operation (reduceOp)
    };
    std::mutex m;
    std::condition_variable cv;
    State state[SIMD_WIDTH];
    Op op[SIMD_WIDTH];
    const void *site[SIMD_WIDTH];
    uint32_t value[SIMD_WIDTH];
    uint32_t arg[SIMD_WIDTH];
    uint64_t result[SIMD_WIDTH];
    bool done[SIMD_WIDTH];
    bool active[SIMD_WIDTH];
    unsigned size = 0;
    unsigned starved = 0;

    void reset()
    {
        std::lock_guard<std::mutex> l(m);
        for (unsigned i = 0; i < SIMD_WIDTH; i++)
        {
            state[i] = Running;
            done[i] = false;
            active[i] = i < size;
        }
        starved = 0;
    }
    // (with m held)
    void resolveLocked()
    {
        int first = -1, earliest = -1;
        for (unsigned i = 0; i < size; i++)
        {
            if (state[i] == Running)
                return;
            if (state[i] != AtOp)
                continue;
            if (first < 0)
                first = int(i);
            if (earliest < 0 || (uintptr_t)site[i] < (uintptr_t)site[earliest])
                earliest = int(i);
        }
        if (first < 0)
            return;
        // the earliest call site in program order goes first (min-PC reconvergence): the lanes of a divergent
        // branch finish its SIMD-group operations before the others, waiting at the join, take part in the join's
        // with them. A run of resolutions that leave lanes waiting elsewhere (a spin loop with a SIMD-group operation
        // waiting for a lane at a later site) falls back to the lowest waiting lane's site now and then.
        const void *at = site[earliest];
        if (++starved > 4096)
        {
            at = site[first];
            starved = 0;
        }
        uint64_t part = 0, ballot = 0;
        for (unsigned i = 0; i < size; i++)
            if (state[i] == AtOp && site[i] == at)
            {
                part |= uint64_t(1) << i;
                if (value[i])
                    ballot |= uint64_t(1) << i;
            }
        for (unsigned i = 0; i < size; i++)
            if ((part >> i) & 1)
            {
                switch (op[i])
                {
                case OpBallot:
                    result[i] = ballot;
                    break;
                case OpShuffle:
                    result[i] = (arg[i] < size && ((part >> arg[i]) & 1)) ? value[arg[i]] : value[i];
                    break;
                case OpReduce:
                    result[i] = reduce(part, arg[i]);
                    break;
                default:
                    result[i] = 0;
                }
                done[i] = true;
                state[i] = Running;
            }
        bool left = false;
        for (unsigned i = 0; i < size; i++)
            left |= state[i] == AtOp;
        if (!left)
            starved = 0;
        cv.notify_all();
    }
    // the reduction of the values of the lanes of part: 0 sum, 1 umin, 2 umax, 3 smin, 4 smax, 5 and, 6 or, 7 xor
    uint32_t reduce(uint64_t part, uint32_t k) const
    {
        uint32_t r = 0;
        bool first = true;
        for (unsigned j = 0; j < size; j++)
        {
            if (!((part >> j) & 1))
                continue;
            uint32_t x = value[j];
            if (first)
            {
                r = x;
                first = false;
                continue;
            }
            switch (k)
            {
            case 0: r += x; break;
            case 1: r = x < r ? x : r; break;
            case 2: r = x > r ? x : r; break;
            case 3: r = int32_t(x) < int32_t(r) ? x : r; break;
            case 4: r = int32_t(x) > int32_t(r) ? x : r; break;
            case 5: r &= x; break;
            case 6: r |= x; break;
            default: r ^= x; break;
            }
        }
        return r;
    }
    uint64_t operate(unsigned lane, Op o, const void *at, uint32_t v, uint32_t a)
    {
        std::unique_lock<std::mutex> l(m);
        state[lane] = AtOp;
        op[lane] = o;
        site[lane] = at;
        value[lane] = v;
        arg[lane] = a;
        done[lane] = false;
        resolveLocked();
        cv.wait(l, [&] { return done[lane]; });
        done[lane] = false;
        return result[lane];
    }
    void unblockAll()
    {
        std::lock_guard<std::mutex> l(m);
        for (unsigned i = 0; i < size; i++)
            if (state[i] == Blocked)
                state[i] = Running;
    }
    void setState(unsigned lane, State st)
    {
        std::lock_guard<std::mutex> l(m);
        state[lane] = st;
        if (st == Exited)
            active[lane] = false;
        if (st != Running)
            resolveLocked();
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
    // (the call site tells divergent SIMD-group operations apart)
    // (the barrier's release marks its lanes running again before any of them can reach a SIMD-group operation)
    __attribute__((noinline)) void zsw_tg_barrier()
    {
        t_ctx.simd->setState(t_ctx.lane, SimdGroup::Blocked);
        t_ctx.group->tgBarrier.arriveAndWait();
    }
    // (site: the SIMD-group operation's call site in the kernel, numbered by splitSimdCallSites)
    __attribute__((noinline)) void zsw_simd_barrier(uint64_t site)
    {
        t_ctx.simd->operate(t_ctx.lane, SimdGroup::OpBarrier, (const void *)(uintptr_t)site, 0, 0);
    }
    __attribute__((noinline)) uint32_t zsw_simd_shuffle(uint32_t value, uint32_t srcLane, uint64_t site)
    {
        return uint32_t(t_ctx.simd->operate(t_ctx.lane, SimdGroup::OpShuffle, (const void *)(uintptr_t)site, value, srcLane));
    }
    // the host's rounding mode around a directed-rounding operation (directedRoundings): 0 nearest, 1 down,
    // 2 up, 3 toward zero
    __attribute__((noinline)) void zsw_setround(uint32_t mode)
    {
        static const int modes[4] = {FE_TONEAREST, FE_DOWNWARD, FE_UPWARD, FE_TOWARDZERO};
        fesetround(modes[mode & 3]);
    }
    __attribute__((noinline)) uint64_t zsw_simd_ballot(uint32_t predicate, uint64_t site)
    {
        return t_ctx.simd->operate(t_ctx.lane, SimdGroup::OpBallot, (const void *)(uintptr_t)site, predicate != 0, 0);
    }
    // air.simd_{sum,min,max,and,or,xor} of 32-bit integers over the active lanes (op: SimdGroup::reduce)
    __attribute__((noinline)) uint32_t zsw_simd_reduce(uint32_t value, uint32_t op, uint64_t site)
    {
        return uint32_t(t_ctx.simd->operate(t_ctx.lane, SimdGroup::OpReduce, (const void *)(uintptr_t)site, value, op));
    }
    // air.atomic.global.{add,sub}.f32: the GPU's float atomic on device memory flushes subnormal inputs and results to
    // sign-preserving zero (PTX's atom / red .global.add.f32 without .noftz, which ZLUDA maps to it); returns the old
    // value as stored
    __attribute__((noinline)) float zsw_atomic_fadd_ftz(float *p, float v, uint32_t sub)
    {
        auto ftz = [](float x) { return std::fabs(x) < FLT_MIN ? std::copysign(0.0f, x) : x; };
        uint32_t *w = (uint32_t *)p;
        uint32_t old = __atomic_load_n(w, __ATOMIC_RELAXED);
        for (;;)
        {
            float a = ftz(__builtin_bit_cast(float, old)), c = ftz(v);
            float r = ftz(sub ? a - c : a + c);
            if (__atomic_compare_exchange_n(w, &old, __builtin_bit_cast(uint32_t, r), false, __ATOMIC_RELAXED,
                                            __ATOMIC_RELAXED))
                return __builtin_bit_cast(float, old);
        }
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

// a constant GEP of a null (or another such) pointer or an integer constant cast to a pointer, in the flat address
// space: an integer sentinel the lowering turned into a pointer on one path of a phi (null - 1, which the other
// path's checks keep from being dereferenced)
Constant *flatGepConstant(Constant *k)
{
    auto *ce = dyn_cast<ConstantExpr>(k);
    // (which constant folding makes an integer to pointer cast of the constant)
    if (ce && ce->getOpcode() == Instruction::IntToPtr && isa<ConstantInt>(ce->getOperand(0)))
        return ConstantExpr::getIntToPtr(ce->getOperand(0), flatType(ce->getType()));
    if (!ce || ce->getOpcode() != Instruction::GetElementPtr)
        return nullptr;
    auto *gep = cast<GEPOperator>(ce);
    Constant *base = cast<Constant>(gep->getPointerOperand());
    Constant *nb = base->isNullValue() ? Constant::getNullValue(flatType(base->getType())) : flatGepConstant(base);
    if (!nb)
        return nullptr;
    SmallVector<Constant *, 4> idx;
    for (auto it = gep->idx_begin(); it != gep->idx_end(); ++it)
        idx.push_back(cast<Constant>(it->get()));
    return ConstantExpr::getGetElementPtr(gep->getSourceElementType(), nb, idx);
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
                else if (Constant *fk = flatGepConstant(k))
                    u.set(fk);
                else
                {
                    std::string text;
                    raw_string_ostream os(text);
                    k->print(os);
                    fail("unsupported pointer constant in AIR: " + os.str());
                }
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

// air.simd_<op>.<u|s>.i32, the integer reductions: the operation's number in SimdGroup::reduce, or -1
static int simdReduceOp(StringRef n)
{
    if (!n.consume_front("air.simd_"))
        return -1;
    StringRef op = n.take_until([](char c) { return c == '.'; });
    n = n.drop_front(op.size());
    bool s = n.starts_with(".s.i32");
    if (!s && !n.starts_with(".u.i32"))
        return -1;
    if (op == "sum")
        return 0;
    if (op == "min")
        return s ? 3 : 1;
    if (op == "max")
        return s ? 4 : 2;
    if (op == "and")
        return 5;
    if (op == "or")
        return 6;
    if (op == "xor")
        return 7;
    return -1;
}

// Gives an air.* declaration a host implementation
// SIMD-group operations are told apart by their call site: every call of one gets its own copy of the air.*
// function, named NAME.zsw.site.N, N numbering the calls in the order of the code (the lanes waiting at the same copy
// execute it together, the earliest in the code first: see SimdGroup::tryExecute)
static bool isSimdOp(StringRef n)
{
    return n == "air.simdgroup.barrier" || n.starts_with("air.simd_shuffle.") || n.starts_with("air.simd_ballot.") ||
           simdReduceOp(n) >= 0;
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
        FunctionCallee fc = m.getOrInsertFunction(fname, FunctionType::get(ret, params, false));
        // SIMD-group and threadgroup operations find their partners by call site (SimdGroup::operate): the
        // optimizer must not merge two of them (divergent paths' activemask / ballot sunk into their join) or
        // move them across control flow
        if (StringRef(fname).starts_with("zsw_simd_") || StringRef(fname).starts_with("zsw_tg_"))
            if (auto *hf = dyn_cast<Function>(fc.getCallee()))
            {
                hf->addFnAttr(Attribute::NoMerge);
                hf->addFnAttr(Attribute::Convergent);
            }
        return fc;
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
    if (int k = simdReduceOp(name); k >= 0)
    {
        Value *r = b.CreateCall(host("zsw_simd_reduce", b.getInt32Ty(), {b.getInt32Ty(), b.getInt32Ty(), b.getInt64Ty()}),
                                {b.CreateZExtOrTrunc(arg(0), b.getInt32Ty()), b.getInt32(k), b.getInt64(simdSite(f))});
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
            // (ptr object, ptr expected, T desired, order_s, order_f, scope, volatile) -> T found (or i1 success)
            Type *t = arg(2)->getType();
            Value *expected = b.CreateLoad(t, arg(1));
            auto *cx = b.CreateAtomicCmpXchg(ptr, expected, arg(2), MaybeAlign(), AtomicOrdering::Monotonic,
                                             AtomicOrdering::Monotonic);
            b.CreateStore(b.CreateExtractValue(cx, 0), arg(1));
            return ret(rt->isIntegerTy(1) ? b.CreateExtractValue(cx, 1) : b.CreateExtractValue(cx, 0));
        }
        AtomicRMWInst::BinOp bop;
        bool fp = rt->isFloatingPointTy();
        if (fp && rt->isFloatTy() && parts[2] == "global" && (op == "add" || op == "sub"))
        {
            LLVMContext &c = b.getContext();
            Module *m = b.GetInsertBlock()->getModule();
            FunctionCallee f = m->getOrInsertFunction(
                "zsw_atomic_fadd_ftz",
                FunctionType::get(rt, {PointerType::get(c, 0), rt, Type::getInt32Ty(c)}, false));
            Value *p0 = ptr->getType()->getPointerAddressSpace() ? b.CreateAddrSpaceCast(ptr, PointerType::get(c, 0)) : ptr;
            return ret(b.CreateCall(f, {p0, arg(1), b.getInt32(op == "sub")}));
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

// The host's code generator may not select bfloat arithmetic (AArch64 without +bf16): every bfloat operation is done
// in float, with the conversions on the bits (round to nearest even, NaN kept quiet). Rounding a binary32 result of a
// bfloat addition, multiplication or division again to bfloat is exact (binary32 has more than 2p + 2 bits).
// Directed roundings (PTX .rz / .rm / .rp, kept by air_lower.cpp as constrained intrinsics with a static rounding
// for the AIR writer's soft-f64): the host computes each between switches of its own rounding mode, the intrinsic
// marked dynamic so that the host compiler neither folds nor moves it across the switches
void directedRoundings(Module &m)
{
    LLVMContext &c = m.getContext();
    FunctionCallee setround =
        m.getOrInsertFunction("zsw_setround", FunctionType::get(Type::getVoidTy(c), {Type::getInt32Ty(c)}, false));
    std::vector<ConstrainedFPIntrinsic *> calls;
    for (Function &f : m)
        for (Instruction &i : instructions(f))
            if (auto *cfp = dyn_cast<ConstrainedFPIntrinsic>(&i))
                if (auto rm = cfp->getRoundingMode(); rm && *rm != RoundingMode::NearestTiesToEven && *rm != RoundingMode::Dynamic)
                    calls.push_back(cfp);
    for (ConstrainedFPIntrinsic *cfp : calls)
    {
        RoundingMode rm = *cfp->getRoundingMode();
        unsigned mode = rm == RoundingMode::TowardNegative ? 1 : rm == RoundingMode::TowardPositive ? 2
                      : rm == RoundingMode::TowardZero      ? 3 : 0;
        IRBuilder<> b(cfp);
        b.CreateCall(setround, {b.getInt32(mode)});
        b.SetInsertPoint(cfp->getNextNode());
        b.CreateCall(setround, {b.getInt32(0)});
        unsigned idx = cfp->arg_size() - 2; // (rounding, then exception behaviour, last)
        cfp->setArgOperand(idx, MetadataAsValue::get(c, MDString::get(c, "round.dynamic")));
        cfp->addFnAttr(Attribute::StrictFP);
        cfp->getFunction()->addFnAttr(Attribute::StrictFP);
    }
}

// NaN results as PTX defines them (the GPU's arithmetic gives them; the host's passes payloads through in its own
// order): binary32 arithmetic gives the canonical NaN, 0x7fffffff, whatever the inputs; binary64 keeps payloads
// (9.7.3): the first NaN operand, quietened, or the canonical 0x7fffffffffffffff for an invalid operation. Applied
// to arithmetic instructions and math calls; calls that only move bits (shuffles, broadcasts, abs, copysign,
// atomics, loads) keep theirs.
// calls whose float result is an operand's bits (not arithmetic)
static bool movesBits(StringRef n)
{
    for (const char *k : {"simd", "quad", "shuffle", "broadcast", "fabs", "copysign", "atomic", "load", "read",
                          "sample", "select", "zsw_", "ssa.copy", "bitcast", "as_type", "neg"})
        if (n.contains(k))
            return true;
    return false;
}

void canonicalNaNs(Module &m)
{
    std::vector<Instruction *> work;
    for (Function &f : m)
        for (Instruction &i : instructions(f))
        {
            Type *st = i.getType()->getScalarType();
            if (!st->isFloatTy() && !st->isDoubleTy())
                continue;
            // (fsub -0.0, x is a negation: a sign flip)
            if (PatternMatch::match(&i, PatternMatch::m_FNeg(PatternMatch::m_Value())))
                continue;
            // (binary16 arithmetic computed in binary32: its NaN is the 16-bit operation's)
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

void promoteBFloat(Module &m)
{
    LLVMContext &c = m.getContext();
    auto isBF = [](Type *t) { return t->getScalarType()->isBFloatTy(); };
    auto shape = [](Type *like, Type *scalar) -> Type * {
        if (auto *vt = dyn_cast<VectorType>(like))
            return VectorType::get(scalar, vt->getElementCount());
        return scalar;
    };
    auto ext = [&](IRBuilder<> &b, Value *v) -> Value * {
        Type *t = v->getType();
        Value *bits = b.CreateZExt(b.CreateBitCast(v, shape(t, b.getInt16Ty())), shape(t, b.getInt32Ty()));
        return b.CreateBitCast(b.CreateShl(bits, 16), shape(t, b.getFloatTy()));
    };
    auto trunc = [&](IRBuilder<> &b, Value *f, Type *to) -> Value * {
        Type *t = f->getType();
        if (!t->getScalarType()->isFloatTy())
            f = b.CreateFPTrunc(f, shape(t, b.getFloatTy()));
        Type *i32 = shape(f->getType(), b.getInt32Ty());
        auto k = [&](uint32_t x) { return ConstantInt::get(i32, x); };
        Value *bits = b.CreateBitCast(f, i32);
        Value *lsb = b.CreateAnd(b.CreateLShr(bits, k(16)), k(1));
        Value *rounded = b.CreateLShr(b.CreateAdd(bits, b.CreateAdd(lsb, k(0x7fff))), k(16));
        Value *nan = b.CreateOr(b.CreateLShr(bits, k(16)), k(0x40));
        Value *r = b.CreateSelect(b.CreateFCmpUNO(f, f), nan, rounded);
        return b.CreateBitCast(b.CreateTrunc(r, shape(i32, b.getInt16Ty())), to);
    };
    for (Function &f : m)
        for (Instruction &i : make_early_inc_range(instructions(f)))
        {
            IRBuilder<> b(&i);
            Value *r = nullptr;
            if (auto *ce = dyn_cast<CastInst>(&i); ce && (ce->getOpcode() == Instruction::FPExt ||
                                                          ce->getOpcode() == Instruction::FPTrunc))
            {
                bool fromBF = isBF(ce->getSrcTy()), toBF = isBF(ce->getDestTy());
                if (!fromBF && !toBF)
                    continue;
                Value *v = fromBF ? ext(b, ce->getOperand(0)) : ce->getOperand(0);
                if (toBF)
                    r = trunc(b, v, ce->getDestTy());
                else
                    r = v->getType() == ce->getDestTy() ? v : b.CreateFPExt(v, ce->getDestTy());
            }
            else if (auto *ce = dyn_cast<CastInst>(&i); ce && (isBF(ce->getSrcTy()) || isBF(ce->getDestTy())) &&
                                                         ce->getOpcode() != Instruction::BitCast)
            {
                // int <-> bfloat conversions through float
                if (isBF(ce->getSrcTy()))
                    r = b.CreateCast(ce->getOpcode(), ext(b, ce->getOperand(0)), ce->getDestTy());
                else
                    r = trunc(b, b.CreateCast(ce->getOpcode(), ce->getOperand(0), shape(ce->getDestTy(), b.getFloatTy())),
                              ce->getDestTy());
            }
            else if (auto *cmp = dyn_cast<FCmpInst>(&i); cmp && isBF(cmp->getOperand(0)->getType()))
                r = b.CreateFCmp(cmp->getPredicate(), ext(b, cmp->getOperand(0)), ext(b, cmp->getOperand(1)));
            else if ((isa<BinaryOperator>(i) || isa<UnaryOperator>(i)) && isBF(i.getType()))
            {
                auto *n = i.clone();
                for (unsigned k = 0; k < n->getNumOperands(); k++)
                    n->setOperand(k, ext(b, n->getOperand(k)));
                n->mutateType(shape(i.getType(), b.getFloatTy()));
                b.Insert(n);
                r = trunc(b, n, i.getType());
            }
            else if (auto *ii = dyn_cast<IntrinsicInst>(&i); ii && (isBF(i.getType()) ||
                                                              (ii->arg_size() && isBF(ii->getArgOperand(0)->getType()))))
            {
                SmallVector<Value *, 4> args;
                for (Value *a : ii->args())
                    args.push_back(isBF(a->getType()) ? ext(b, a) : a);
                SmallVector<Type *, 2> tys;
                Type *ft = shape(isBF(i.getType()) ? i.getType() : ii->getArgOperand(0)->getType(), b.getFloatTy());
                Value *n = b.CreateIntrinsic(ft, ii->getIntrinsicID(), args);
                if (!Intrinsic::isOverloaded(ii->getIntrinsicID()))
                    continue;
                r = isBF(i.getType()) ? trunc(b, n, i.getType()) : n;
                (void)tys;
            }
            if (r)
            {
                i.replaceAllUsesWith(r);
                i.eraseFromParent();
            }
        }
}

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
    // the kernel's threadgroup window: its static threadgroup variables, then the dynamic threadgroup buffers of a
    // dispatch (see tgWindow)
    uint8_t *tgStatic = nullptr;
    ~CompiledKernel();
    // !air.compile_options has air.compile.denorms_disable: binary32 subnormal operands and results of
    // arithmetic are flushed to zero (the threads run with the host's flush-to-zero / denormals-are-zero)
    bool flushDenormals = false;
};

namespace
{
// Threadgroup memory: one window per kernel, its static variables at the start and the dynamic threadgroup buffers
// of a dispatch after them. An integer threadgroup address is the offset in the window, as on a GPU (PTX takes
// 32-bit .shared addresses with mov.u32 %r, var, and the first variable is at 0): the kernel's ptrtoint / inttoptr
// of threadgroup pointers subtract / add the window's host address. (Host addresses truncated to 32 bits pointed
// elsewhere: TMA copies through them wrote over the heap.)
constexpr uint64_t TG_DYNAMIC_RESERVE = 64 * 1024; // (Metal: 32 KiB of threadgroup memory in all)
uint8_t *tgAlloc(uint64_t size)
{
    size = (size + 0xFFFF) & ~uint64_t(0xFFFF);
    void *p = mmap(nullptr, size, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    return p == MAP_FAILED ? nullptr : (uint8_t *)p;
}
void tgFree(uint8_t *p, uint64_t size)
{
    if (p)
        munmap(p, (size + 0xFFFF) & ~uint64_t(0xFFFF));
}
uint64_t tgDynamicStart(uint64_t staticBytes) { return (staticBytes + 255) & ~uint64_t(255); }
// ZLUDA_SW_POISON_TG=1: threadgroup memory starts filled with 0xA5 in every threadgroup (Metal leaves it
// undefined), so a kernel relying on zeroed threadgroup memory fails here instead of hanging a GPU
bool poisonThreadgroupMemory()
{
    static const bool on = getenv("ZLUDA_SW_POISON_TG") && *getenv("ZLUDA_SW_POISON_TG") == '1';
    return on;
}
} // namespace
CompiledKernel::~CompiledKernel() { tgFree(tgStatic, tgDynamicStart(staticThreadgroup) + TG_DYNAMIC_RESERVE); }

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
                // threadgroup memory: Metal's air.buffer with air.address_space 3 (or the older air.threadgroup)
                bool tg = kind == "air.threadgroup";
                for (unsigned k = 2; k + 1 < a->getNumOperands(); k++)
                    if (isa<MDString>(a->getOperand(k)) && mdString(a->getOperand(k)) == "air.address_space")
                        tg |= mdconst::extract<ConstantInt>(a->getOperand(k + 1))->getZExtValue() == 3;
                bindings[idx] = {tg ? ArgBinding::Threadgroup : ArgBinding::Buffer, loc};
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
        // the static threadgroup variables' offsets in the low region
        std::vector<std::pair<std::string, uint64_t>> tgGlobals;
        if (NamedMDNode *opts = m->getNamedMetadata("air.compile_options"))
            for (MDNode *o : opts->operands())
                if (o->getNumOperands() == 1)
                    if (auto *str = dyn_cast<MDString>(o->getOperand(0).get()))
                        if (str->getString() == "air.compile.denorms_disable")
                            result->flushDenormals = true;
        for (GlobalVariable &gv : m->globals())
            if (gv.getAddressSpace() == 3)
            {
                uint64_t al = gv.getAlign() ? gv.getAlign()->value() : 16;
                uint64_t at = (result->staticThreadgroup + al - 1) / al * al;
                tgGlobals.push_back({gv.getName().str(), at});
                result->staticThreadgroup = at + m->getDataLayout().getTypeAllocSize(gv.getValueType());
            }
        result->tgStatic = tgAlloc(tgDynamicStart(result->staticThreadgroup) + TG_DYNAMIC_RESERVE);
        if (!result->tgStatic)
            fail("cannot allocate threadgroup memory");
        {
            // integer threadgroup addresses are window offsets
            Constant *base = ConstantInt::get(Type::getInt64Ty(c), (uint64_t)(uintptr_t)result->tgStatic);
            for (GlobalVariable &gv : m->globals())
                if (gv.getAddressSpace() == 3)
                    convertUsersOfConstantsToInstructions({&gv});
            std::vector<Instruction *> casts;
            for (Function &f : *m)
                for (Instruction &i : instructions(f))
                    if ((isa<PtrToIntInst>(i) && i.getOperand(0)->getType()->getPointerAddressSpace() == 3) ||
                        (isa<IntToPtrInst>(i) && i.getType()->getPointerAddressSpace() == 3))
                        casts.push_back(&i);
            for (Instruction *i : casts)
            {
                IRBuilder<> cb(i);
                if (isa<PtrToIntInst>(i))
                {
                    Value *full = cb.CreatePtrToInt(i->getOperand(0), cb.getInt64Ty());
                    Value *off = cb.CreateZExtOrTrunc(cb.CreateSub(full, base), i->getType());
                    i->replaceAllUsesWith(off);
                }
                else
                {
                    Value *x = cb.CreateZExtOrTrunc(i->getOperand(0), cb.getInt64Ty());
                    Value *p = cb.CreateIntToPtr(cb.CreateAdd(x, base), i->getType());
                    i->replaceAllUsesWith(p);
                }
                i->eraseFromParent();
            }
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
        promoteBFloat(*m);
        directedRoundings(*m);
        canonicalNaNs(*m);
        for (Function &f : *m)
            if (f.isDeclaration() && !f.isIntrinsic() && !f.use_empty() && !f.getName().starts_with("zsw_"))
                fail("AIR module references unknown external function " + f.getName());
        // (after the address spaces are the host's) the threadgroup variables become their addresses in the region
        for (auto &[n, at] : tgGlobals)
            if (GlobalVariable *gv = m->getNamedGlobal(n))
            {
                Constant *addr = ConstantExpr::getIntToPtr(
                    ConstantInt::get(Type::getInt64Ty(c), (uint64_t)(uintptr_t)result->tgStatic + at), gv->getType());
                gv->replaceAllUsesWith(addr);
                gv->eraseFromParent();
            }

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
        def("zsw_simd_reduce", (void *)&zsw_simd_reduce);
        def("zsw_setround", (void *)&zsw_setround);
        def("zsw_atomic_fadd_ftz", (void *)&zsw_atomic_fadd_ftz);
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
    struct Region
    {
        uint8_t *p = nullptr;
        uint64_t size = 0;
    };
    std::vector<Region> tgMemory(MAX_BUFFERS);
    uint64_t dynamicUsed = 0;
    void *bindings[2 * MAX_BUFFERS] = {};
    for (unsigned i = 0; i < MAX_BUFFERS; i++)
    {
        bindings[i] = args.buffers[i];
        if (args.threadgroupLength[i])
        {
            // (in the kernel's window, after its static variables)
            uint64_t at = (dynamicUsed + 15) & ~uint64_t(15);
            if (at + args.threadgroupLength[i] > TG_DYNAMIC_RESERVE)
            {
                error = "threadgroup memory too large";
                return false;
            }
            tgMemory[i].p = k.tgStatic + tgDynamicStart(k.staticThreadgroup) + at;
            tgMemory[i].size = args.threadgroupLength[i];
            dynamicUsed = at + tgMemory[i].size;
            bindings[MAX_BUFFERS + i] = tgMemory[i].p;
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
    auto rearm = [&]() {
        const int fill = poisonThreadgroupMemory() ? 0xA5 : 0;
        if (k.tgStatic && k.staticThreadgroup)
            memset(k.tgStatic, fill, k.staticThreadgroup);
        for (auto &m : tgMemory)
            if (m.p)
                memset(m.p, fill, m.size);
        state.tgBarrier.reset(unsigned(threads));
        for (auto &sg : state.simds)
        {
            sg->reset();
        }
    };
    state.tgBarrier.onRelease = [&state] {
        for (auto &sg : state.simds)
            sg->unblockAll();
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
            sg->setState(t_ctx.lane, SimdGroup::Exited);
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
