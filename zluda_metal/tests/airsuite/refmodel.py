"""Reference semantics of PTX instructions, written from the PTX ISA text.

Integers are Python integers (exact), masked to the operand width. Floating point is IEEE 754 binary16 / bfloat16 /
binary32 / binary64 evaluated exactly with fractions.Fraction and rounded once, in the rounding mode the instruction
names (.rn .rz .rm .rp), with subnormals unless .ftz is given (PTX ISA, "Floating-Point Instructions": sm_20+
.f32 supports subnormals by default; .ftz flushes subnormal inputs and results to sign-preserving zero).

Nothing here is derived from a vendor compiler, library or header: every rule cites the ISA section it implements.
A function returns None when the ISA leaves the result unspecified for those inputs; the generator then drops that
input vector instead of guessing.
"""
from fractions import Fraction
import math

# --------------------------------------------------------------------------------------------------- integers
WIDTH = {"u8": 8, "s8": 8, "b8": 8, "u16": 16, "s16": 16, "b16": 16, "u32": 32, "s32": 32, "b32": 32,
         "u64": 64, "s64": 64, "b64": 64, "f16": 16, "bf16": 16, "f32": 32, "f64": 64, "pred": 1}


def width(t):
    return WIDTH[t]


def mask(t):
    return (1 << WIDTH[t]) - 1


def signed(t):
    return t[0] == "s"


def to_signed(x, w):
    x &= (1 << w) - 1
    return x - (1 << w) if x >> (w - 1) else x


def val(x, t):
    """the integer an operand of type t holds"""
    return to_signed(x, WIDTH[t]) if signed(t) else x & mask(t)


def wrap(x, t):
    return x & mask(t)


def sat(x, t):
    w = WIDTH[t]
    lo, hi = (-(1 << (w - 1)), (1 << (w - 1)) - 1) if signed(t) else (0, (1 << w) - 1)
    return wrap(min(max(x, lo), hi), t)


def int_range(t):
    w = WIDTH[t]
    return (-(1 << (w - 1)), (1 << (w - 1)) - 1) if signed(t) else (0, (1 << w) - 1)


# Integer Arithmetic Instructions
def add(a, b, t):
    return wrap(val(a, t) + val(b, t), t)


def sub(a, b, t):
    return wrap(val(a, t) - val(b, t), t)


def add_sat(a, b, t):  # add.sat.s32: clamped to MININT..MAXINT
    return sat(val(a, t) + val(b, t), t)


def sub_sat(a, b, t):
    return sat(val(a, t) - val(b, t), t)


def mul_lo(a, b, t):
    return wrap(val(a, t) * val(b, t), t)


def mul_hi(a, b, t):
    return wrap((val(a, t) * val(b, t)) >> WIDTH[t], t)


def wide(t):
    return t[0] + str(2 * WIDTH[t])


def mul_wide(a, b, t):  # result type is twice the width of the operands
    return wrap(val(a, t) * val(b, t), wide(t))


def mad_lo(a, b, c, t):
    return wrap(val(a, t) * val(b, t) + val(c, t), t)


def mad_hi(a, b, c, t):
    return wrap(((val(a, t) * val(b, t)) >> WIDTH[t]) + val(c, t), t)


def mad_wide(a, b, c, t):
    return wrap(val(a, t) * val(b, t) + val(c, wide(t)), wide(t))


def mul24(a, b, t, hi):
    """mul24.lo / .hi: the 48-bit product of the low 24 bits (sign extended for .s32); .lo its low 32 bits,
    .hi bits 47..16"""
    x, y = a & 0xFFFFFF, b & 0xFFFFFF
    if signed(t):
        x, y = to_signed(x, 24), to_signed(y, 24)
    p = x * y
    return wrap(p >> 16 if hi else p, t)


def sad(a, b, c, t):  # d = c + |a - b|
    return wrap(val(c, t) + abs(val(a, t) - val(b, t)), t)


def div(a, b, t):
    """division by zero yields an unspecified, machine-specific value (None). The ISA makes the remainder of
    negative operands machine-dependent ("depends on whether divide rounds toward zero or negative infinity"), so
    for signed types only quotients that both roundings agree on are checked: non-negative operands, or exact
    division; MIN / -1 is not specified either."""
    x, y = val(a, t), val(b, t)
    if y == 0:
        return None
    if signed(t) and (x < 0 or y < 0) and x % y != 0:
        return None
    q = abs(x) // abs(y)
    q = -q if (x < 0) != (y < 0) else q
    if signed(t) and not int_range(t)[0] <= q <= int_range(t)[1]:
        return None
    return wrap(q, t)


def rem(a, b, t):
    x, y = val(a, t), val(b, t)
    q = div(a, b, t)
    if q is None:
        return None
    return wrap(x - val(q, t) * y, t)


def iabs(a, t):  # d = |a|; the ISA does not say what the most negative value gives
    if val(a, t) == int_range(t)[0]:
        return None
    return wrap(abs(val(a, t)), t)


def ineg(a, t):  # d = -a; the most negative value is not specified
    if signed(t) and val(a, t) == int_range(t)[0]:
        return None
    return wrap(-val(a, t), t)


def imin(a, b, t):
    return wrap(min(val(a, t), val(b, t)), t)


def imax(a, b, t):
    return wrap(max(val(a, t), val(b, t)), t)


def popc(a, t):  # result .u32
    return bin(a & mask(t)).count("1")


def clz(a, t):  # result .u32
    a &= mask(t)
    return WIDTH[t] - a.bit_length()


def brev(a, t):
    w = WIDTH[t]
    return int(format(a & mask(t), "0%db" % w)[::-1], 2)


def bfind(a, t, shiftamt):
    """the bit position of the most significant non-sign bit; 0xffffffff when there is none. For signed types a
    negative input searches for the most significant 0. .shiftamt returns the left shift that brings that bit to
    the most significant position (width - 1 - position)."""
    w = WIDTH[t]
    x = a & mask(t)
    if signed(t) and x >> (w - 1):
        x = ~x & mask(t)
    if x == 0:
        return 0xFFFFFFFF
    pos = x.bit_length() - 1
    return (w - 1 - pos) if shiftamt else pos


def bfe(a, pos, ln, t):
    """bfe.type d, a, b, c (ISA pseudocode): msb = width-1; pos = b[7:0]; len = c[7:0];
    sbit = (signed && len != 0) ? a[min(pos+len-1, msb)] : 0; d[i] = (i < len && pos+i <= msb) ? a[pos+i] : sbit"""
    w = WIDTH[t]
    msb = w - 1
    pos &= 0xFF
    ln &= 0xFF
    a &= mask(t)
    sbit = (a >> min(pos + ln - 1, msb)) & 1 if signed(t) and ln != 0 else 0
    d = 0
    for i in range(w):
        bit = (a >> (pos + i)) & 1 if (i < ln and pos + i <= msb) else sbit
        d |= bit << i
    return d


def bfi(a, b, pos, ln, t):
    """bfi.type f, a, b, c, d: f = b; for (i = 0; i < len && pos+i <= msb; i++) f[pos+i] = a[i]"""
    w = WIDTH[t]
    pos &= 0xFF
    ln &= 0xFF
    f = b & mask(t)
    i = 0
    while i < ln and pos + i <= w - 1:
        f = (f & ~(1 << (pos + i))) | (((a >> i) & 1) << (pos + i))
        i += 1
    return f & mask(t)


PRMT_MODES = {  # mode -> for selector c[1:0], the source byte of d.b0 .. d.b3
    "f4e": [[0, 1, 2, 3], [1, 2, 3, 4], [2, 3, 4, 5], [3, 4, 5, 6]],
    "b4e": [[0, 7, 6, 5], [1, 0, 7, 6], [2, 1, 0, 7], [3, 2, 1, 0]],
    "rc8": [[0, 0, 0, 0], [1, 1, 1, 1], [2, 2, 2, 2], [3, 3, 3, 3]],
    "ecl": [[0, 1, 2, 3], [1, 1, 2, 3], [2, 2, 2, 3], [3, 3, 3, 3]],
    "ecr": [[0, 0, 0, 0], [0, 1, 1, 1], [0, 1, 2, 2], [0, 1, 2, 3]],
    "rc16": [[0, 1, 0, 1], [2, 3, 2, 3], [0, 1, 0, 1], [2, 3, 2, 3]],
}


def prmt(a, b, c, mode=None):
    """prmt.b32{.mode} d, a, b, c: bytes 0-3 of {b, a} are a's, 4-7 b's. Default mode: each 4-bit selector
    c[4i+3:4i] picks byte c[4i+2:4i] for d.b_i, and when c[4i+3] is set replicates that byte's sign bit."""
    src = ((b & 0xFFFFFFFF) << 32) | (a & 0xFFFFFFFF)
    byte = lambda i: (src >> (8 * i)) & 0xFF
    d = 0
    if mode is None:
        for i in range(4):
            s = (c >> (4 * i)) & 0xF
            v = byte(s & 7)
            if s & 8:
                v = 0xFF if v & 0x80 else 0
            d |= v << (8 * i)
    else:
        sel = PRMT_MODES[mode][c & 3]
        for i in range(4):
            d |= byte(sel[i]) << (8 * i)
    return d


def shf(a, b, c, left, clamp):
    """shf.{l,r}.{clamp,wrap}.b32 d, a, b, c: shift the 64-bit {b, a} by n = clamp ? min(c, 32) : c & 31; .l gives
    the upper 32 bits of the left shift, .r the lower 32 bits of the right shift"""
    n = min(c & 0xFFFFFFFF, 32) if clamp else c & 31
    x = ((b & 0xFFFFFFFF) << 32) | (a & 0xFFFFFFFF)
    return ((x << n) >> 32) & 0xFFFFFFFF if left else (x >> n) & 0xFFFFFFFF


def shl(a, n, t):  # shift amounts greater than the register width are clamped to the width
    n = min(n & 0xFFFFFFFF, WIDTH[t])
    return wrap((a & mask(t)) << n, t)


def shr(a, n, t):  # .s fills with the sign bit, .u/.b with zeros
    n = min(n & 0xFFFFFFFF, WIDTH[t])
    return wrap(val(a, t) >> n, t)


def lop3(a, b, c, lut, t):
    d = 0
    for i in range(WIDTH[t]):
        idx = (((a >> i) & 1) << 2) | (((b >> i) & 1) << 1) | ((c >> i) & 1)
        d |= ((lut >> idx) & 1) << i
    return d


def dp4a(a, b, c, at, bt):
    """dp4a.atype.btype d, a, b, c: d = c + sum of the four products of the bytes of a and b (each byte signed for
    .s32); d is .s32 if either type is signed"""
    ext = lambda x, i, t: to_signed((x >> (8 * i)) & 0xFF, 8) if t == "s32" else (x >> (8 * i)) & 0xFF
    dt = "s32" if "s32" in (at, bt) else "u32"
    s = val(c, dt) + sum(ext(a, i, at) * ext(b, i, bt) for i in range(4))
    return wrap(s, "u32")


def dp2a(a, b, c, at, bt, hi):
    """dp2a.{lo,hi}.atype.btype d, a, b, c: the two 16-bit halves of a times bytes 0,1 (.lo) or 2,3 (.hi) of b"""
    h = lambda x, i: to_signed((x >> (16 * i)) & 0xFFFF, 16) if at == "s32" else (x >> (16 * i)) & 0xFFFF
    o = 2 if hi else 0
    by = lambda x, i: to_signed((x >> (8 * i)) & 0xFF, 8) if bt == "s32" else (x >> (8 * i)) & 0xFF
    dt = "s32" if "s32" in (at, bt) else "u32"
    s = val(c, dt) + h(a, 0) * by(b, o) + h(a, 1) * by(b, o + 1)
    return wrap(s, "u32")


def bmsk(a, b, clamp):
    """bmsk.{clamp,wrap}.b32 d, a, b: the Semantics pseudocode of bmsk (a1 = a & 31, b1 = b & 31; the mask of the
    bits from a1 up, minus the bits from a1 + b1 up; .clamp: a >= 32 gives 0, b >= 32 keeps everything from a)"""
    a &= 0xFFFFFFFF
    b &= 0xFFFFFFFF
    a1, b1 = a & 31, b & 31
    mask0 = 0 if (clamp and a >= 32) else (0xFFFFFFFF << a1) & 0xFFFFFFFF
    ovf = a1 + b1 >= 32 or (clamp and (a >= 32 or b >= 32))
    mask1 = 0 if ovf else (0xFFFFFFFF if b1 == 0 else (0xFFFFFFFF << (a1 + b1)) & 0xFFFFFFFF)
    return mask0 & ~mask1 & 0xFFFFFFFF


def szext(a, b, sign, clamp):
    """szext.{clamp,wrap}.{s32,u32} d, a, b: sign- or zero-extend the low b bits of a (b wraps modulo 32 or clamps to
    32)"""
    a &= 0xFFFFFFFF
    b &= 0xFFFFFFFF
    n = min(b, 32) if clamp else b & 31
    if n == 0:
        return 0
    low = a & ((1 << n) - 1)
    if sign:
        return to_signed(low, n) & 0xFFFFFFFF
    return low


INT_CMP = {
    "eq": lambda x, y: x == y, "ne": lambda x, y: x != y, "lt": lambda x, y: x < y, "le": lambda x, y: x <= y,
    "gt": lambda x, y: x > y, "ge": lambda x, y: x >= y,
    "lo": lambda x, y: x < y, "ls": lambda x, y: x <= y, "hi": lambda x, y: x > y, "hs": lambda x, y: x >= y,
}


def icmp(op, a, b, t):
    if op in ("lo", "ls", "hi", "hs"):  # unsigned comparisons
        return INT_CMP[op](a & mask(t), b & mask(t))
    return INT_CMP[op](val(a, t), val(b, t))


# ---------------------------------------------------------------------------------------------- floating point
FMT = {"f16": (5, 10), "bf16": (8, 7), "f32": (8, 23), "f64": (11, 52)}
CANON_NAN = {"f16": 0x7FFF, "bf16": 0x7FFF, "f32": 0x7FFFFFFF, "f64": 0x7FFFFFFFFFFFFFFF}


class F:
    """a decoded float: kind in ('zero', 'fin', 'inf', 'nan'), sign, exact magnitude (Fraction)"""
    __slots__ = ("kind", "sign", "mag")

    def __init__(self, kind, sign, mag=Fraction(0)):
        self.kind, self.sign, self.mag = kind, sign, mag

    def value(self):
        return -self.mag if self.sign else self.mag

    def __repr__(self):
        return "F(%s,%s,%s)" % (self.kind, "-" if self.sign else "+", self.mag)


def params(t):
    eb, mb = FMT[t]
    bias = (1 << (eb - 1)) - 1
    return eb, mb, bias


def decode(bits, t, ftz=False):
    eb, mb, bias = params(t)
    w = 1 + eb + mb
    bits &= (1 << w) - 1
    sign = bits >> (w - 1)
    e = (bits >> mb) & ((1 << eb) - 1)
    m = bits & ((1 << mb) - 1)
    if e == (1 << eb) - 1:
        return F("nan", sign) if m else F("inf", sign)
    if e == 0:
        if m == 0 or ftz:
            return F("zero", sign)
        return F("fin", sign, Fraction(m, 1 << (mb + bias - 1)))
    return F("fin", sign, Fraction((1 << mb) | m) * Fraction(2) ** (e - bias - mb))


def is_nan(bits, t):
    return decode(bits, t).kind == "nan"


def is_subnormal(bits, t):
    eb, mb, _ = params(t)
    return (bits >> mb) & ((1 << eb) - 1) == 0 and bits & ((1 << mb) - 1) != 0


def max_finite(t):
    eb, mb, bias = params(t)
    return ((1 << (mb + 1)) - 1) * Fraction(2) ** (bias - mb)


def ilog2(q):
    """floor(log2(q)) for a positive Fraction"""
    e = q.numerator.bit_length() - q.denominator.bit_length()
    if Fraction(2) ** e > q:
        e -= 1
    elif Fraction(2) ** (e + 1) <= q:
        e += 1
    return e


def encode_inf(sign, t):
    eb, mb, _ = params(t)
    return (sign << (eb + mb)) | (((1 << eb) - 1) << mb)


def round_frac(x, t, mode="rn", ftz=False, zero_sign=0):
    """round the exact value x (a Fraction) to format t; zero_sign is the sign of an exact zero result.
    Returns (bits, inexact). With ftz a subnormal result becomes a zero of its sign (the ISA flushes results that
    are subnormal; the generator avoids results that round across the normal boundary)."""
    eb, mb, bias = params(t)
    if x == 0:
        return zero_sign << (eb + mb), False
    sign = 1 if x < 0 else 0
    a = -x if sign else x
    emin = 1 - bias
    e = max(ilog2(a), emin)
    q = Fraction(2) ** (e - mb)
    m = a / q
    n = m.numerator // m.denominator
    r = m - n
    inexact = r != 0
    if mode == "rn":
        if r > Fraction(1, 2) or (r == Fraction(1, 2) and n & 1):
            n += 1
    elif mode == "rz":
        pass
    elif mode == "rm":
        if sign and r:
            n += 1
    elif mode == "rp":
        if not sign and r:
            n += 1
    else:
        raise ValueError(mode)
    if n == 1 << (mb + 1):
        n >>= 1
        e += 1
    if e > bias:  # overflow
        if mode == "rn" or (mode == "rm" and sign) or (mode == "rp" and not sign):
            return encode_inf(sign, t), True
        return (sign << (eb + mb)) | (((1 << eb) - 2) << mb) | ((1 << mb) - 1), True
    if n < (1 << mb):  # subnormal (only at emin)
        if ftz:
            return sign << (eb + mb), True
        return (sign << (eb + mb)) | n, inexact
    return (sign << (eb + mb)) | ((e + bias) << mb) | (n - (1 << mb)), inexact


def rounds_near_normal_boundary(x, t):
    """True when |x| is close enough to the smallest normal that flushing before or after rounding could differ"""
    if x == 0:
        return False
    _, mb, bias = params(t)
    tiny = Fraction(2) ** (1 - bias)
    return tiny * (1 - Fraction(1, 1 << (mb - 1))) <= abs(x) < tiny


NAN = "nan"  # marker: the result is a NaN (payload not specified unless canonical is asked for)


def fpack(r, t):
    """a result from an operation helper: int bits, or NAN"""
    return r


def _ftz_in(bits, t, ftz):
    return decode(bits, t, ftz and t == "f32")


def fadd(a, b, t, mode="rn", ftz=False, negate_b=False):
    x, y = _ftz_in(a, t, ftz), _ftz_in(b, t, ftz)
    if negate_b:
        y = F(y.kind, y.sign ^ 1, y.mag)
    if x.kind == "nan" or y.kind == "nan":
        return NAN
    if x.kind == "inf" or y.kind == "inf":
        if x.kind == "inf" and y.kind == "inf" and x.sign != y.sign:
            return NAN
        return encode_inf((x if x.kind == "inf" else y).sign, t)
    s = x.value() + y.value()
    if s == 0:
        if x.kind == "zero" and y.kind == "zero" and x.sign == y.sign:
            zs = x.sign
        else:
            zs = 1 if mode == "rm" else 0
        return round_frac(Fraction(0), t, mode, ftz, zs)[0]
    if ftz and rounds_near_normal_boundary(s, t):
        return None
    return round_frac(s, t, mode, ftz)[0]


def fmul(a, b, t, mode="rn", ftz=False):
    x, y = _ftz_in(a, t, ftz), _ftz_in(b, t, ftz)
    if x.kind == "nan" or y.kind == "nan":
        return NAN
    sign = x.sign ^ y.sign
    if x.kind == "inf" or y.kind == "inf":
        if x.kind == "zero" or y.kind == "zero":
            return NAN
        return encode_inf(sign, t)
    p = x.value() * y.value()
    if p == 0:
        return round_frac(Fraction(0), t, mode, ftz, sign)[0]
    if ftz and rounds_near_normal_boundary(p, t):
        return None
    return round_frac(p, t, mode, ftz)[0]


def ffma(a, b, c, t, mode="rn", ftz=False):
    """fma: a*b+c computed to infinite precision, rounded once"""
    x, y, z = (_ftz_in(v, t, ftz) for v in (a, b, c))
    if "nan" in (x.kind, y.kind, z.kind):
        return NAN
    psign = x.sign ^ y.sign
    if x.kind == "inf" or y.kind == "inf":
        if x.kind == "zero" or y.kind == "zero":
            return NAN
        if z.kind == "inf" and z.sign != psign:
            return NAN
        return encode_inf(psign, t)
    if z.kind == "inf":
        return encode_inf(z.sign, t)
    p = x.value() * y.value()
    s = p + z.value()
    if s == 0:
        if p == 0 and z.kind == "zero" and psign == z.sign:
            zs = z.sign
        else:
            zs = 1 if mode == "rm" else 0
        return round_frac(Fraction(0), t, mode, ftz, zs)[0]
    if ftz and rounds_near_normal_boundary(s, t):
        return None
    return round_frac(s, t, mode, ftz)[0]


def fdiv(a, b, t, mode="rn", ftz=False):
    x, y = _ftz_in(a, t, ftz), _ftz_in(b, t, ftz)
    if x.kind == "nan" or y.kind == "nan":
        return NAN
    sign = x.sign ^ y.sign
    if x.kind == "inf":
        return NAN if y.kind == "inf" else encode_inf(sign, t)
    if y.kind == "inf":
        return round_frac(Fraction(0), t, mode, ftz, sign)[0]
    if y.kind == "zero":
        return NAN if x.kind == "zero" else encode_inf(sign, t)
    if x.kind == "zero":
        return round_frac(Fraction(0), t, mode, ftz, sign)[0]
    q = x.value() / y.value()
    if ftz and rounds_near_normal_boundary(q, t):
        return None
    return round_frac(q, t, mode, ftz)[0]


def frcp(a, t, mode="rn", ftz=False):
    one = round_frac(Fraction(1), t)[0]
    return fdiv(one, a, t, mode, ftz)


def isqrt_frac_bounds(q, t, mode, ftz):
    """correctly rounded sqrt of the positive Fraction q: bisect on representable values"""
    eb, mb, bias = params(t)
    # sqrt(q) = sqrt(n/d); work with an integer square root at a scale far beyond the format's precision
    scale = 2 * (mb + 4 + bias + mb)
    num = q.numerator << (2 * scale)
    s = math.isqrt(num // q.denominator)
    # s/2^scale <= sqrt(q) < (s+1)/2^scale; exact iff s*s*d == n*2^(2 scale)
    exact = s * s * q.denominator == num
    lo = Fraction(s, 1 << scale)
    if exact:
        return round_frac(lo, t, mode, ftz)[0]
    # sqrt(q) lies strictly inside (lo, lo + 2^-scale): rounding of a value strictly between can use lo + half ulp
    # of the scale, which is never a tie or representable point at this precision
    return round_frac(lo + Fraction(1, 1 << (scale + 1)), t, mode, ftz)[0]


def fsqrt(a, t, mode="rn", ftz=False):
    x = _ftz_in(a, t, ftz)
    if x.kind == "nan":
        return NAN
    if x.kind == "zero":
        return x.sign << (WIDTH[t] - 1)
    if x.sign:
        return NAN
    if x.kind == "inf":
        return encode_inf(0, t)
    return isqrt_frac_bounds(x.mag, t, mode, ftz)


def fabs(a, t, ftz=False):
    """abs clears the sign bit (for NaN too: the ISA does not specify the NaN result, see fminmax for canonical)"""
    x = _ftz_in(a, t, ftz)
    if x.kind == "nan":
        return NAN
    if x.kind == "zero":
        return 0
    return a & ((1 << (WIDTH[t] - 1)) - 1)


def fneg(a, t, ftz=False):
    x = _ftz_in(a, t, ftz)
    if x.kind == "nan":
        return NAN
    if x.kind == "zero":
        return (x.sign ^ 1) << (WIDTH[t] - 1)
    return a ^ (1 << (WIDTH[t] - 1))


def fminmax(a, b, t, is_max, ftz=False, nan_mode=False):
    """min / max: if one input is NaN the result is the other; if both are NaN the result is NaN (unspecified for
    .f32). -0.0 < +0.0. With .NaN any NaN input gives the canonical NaN."""
    x, y = _ftz_in(a, t, ftz), _ftz_in(b, t, ftz)
    if x.kind == "nan" or y.kind == "nan":
        if nan_mode or (x.kind == "nan" and y.kind == "nan"):
            return NAN
        r = b if x.kind == "nan" else a
        rv = y if x.kind == "nan" else x
        return (rv.sign << (WIDTH[t] - 1)) if rv.kind == "zero" else r
    key = lambda v: (Fraction(-10 ** 400) if v.sign else Fraction(10 ** 400)) if v.kind == "inf" else \
        (v.value(), 0 if (v.kind == "zero" and v.sign) else 1)
    kx = key(x) if x.kind != "inf" else (key(x), 0)
    ky = key(y) if y.kind != "inf" else (key(y), 0)
    pick_x = (kx >= ky) if is_max else (kx <= ky)
    v, bits = (x, a) if pick_x else (y, b)
    return (v.sign << (WIDTH[t] - 1)) if v.kind == "zero" else bits


def fcmp(op, a, b, t, ftz=False):
    """setp comparisons: eq ne lt le gt ge are ordered (false if either is NaN; ne too), equ neu ltu leu gtu geu
    are unordered (true if either is NaN), num: neither is NaN, nan: either is NaN"""
    x, y = _ftz_in(a, t, ftz), _ftz_in(b, t, ftz)
    unordered = x.kind == "nan" or y.kind == "nan"
    if op == "num":
        return not unordered
    if op == "nan":
        return unordered
    base = op[:2]
    if unordered:
        return op.endswith("u") and len(op) == 3
    fv = lambda v: (float("-inf") if v.sign else float("inf")) if v.kind == "inf" else v.value()
    vx, vy = fv(x), fv(y)
    return {"eq": vx == vy, "ne": vx != vy, "lt": vx < vy, "le": vx <= vy, "gt": vx > vy, "ge": vx >= vy}[base]


def testp(op, a, t):
    x = decode(a, t)
    return {"finite": x.kind in ("zero", "fin"), "infinite": x.kind == "inf", "number": x.kind != "nan",
            "notanumber": x.kind == "nan", "normal": x.kind == "zero" or (x.kind == "fin" and not is_subnormal(a, t)),  # zeros are normal
            "subnormal": x.kind == "fin" and is_subnormal(a, t)}[op]


def copysign(a, b, t):
    """copysign.type d, a, b: d is b with the sign of a"""
    w = WIDTH[t]
    if decode(b, t).kind == "nan":
        return NAN
    return (b & ((1 << (w - 1)) - 1)) | (a & (1 << (w - 1)))


# ---------------------------------------------------------------------------------------------- conversions
def f2i(a, ft, it, mode, ftz=False):
    """cvt.{rni,rzi,rmi,rpi}.int.float: round to an integer, saturate to the destination range; NaN gives 0, but
    1 << (width - 1) when the source is .f64 or the destination is 64-bit (cvt, Integer Notes)"""
    x = decode(a, ft, ftz and ft == "f32")
    lo, hi = int_range(it)
    if x.kind == "nan":
        return (1 << (WIDTH[it] - 1)) if (ft == "f64" or WIDTH[it] == 64) else 0
    if x.kind == "inf":
        return wrap(lo if x.sign else hi, it)
    if x.kind == "zero":
        return 0
    v = x.value()
    fl = v.numerator // v.denominator
    if mode == "rzi":
        n = int(v)  # truncation toward zero
    elif mode == "rmi":
        n = fl
    elif mode == "rpi":
        n = fl if v == fl else fl + 1
    else:  # rni: nearest even
        r = v - fl
        n = fl + 1 if (r > Fraction(1, 2) or (r == Fraction(1, 2) and fl & 1)) else fl
    return wrap(min(max(n, lo), hi), it)


def i2f(a, it, ft, mode):
    v = val(a, it)
    return round_frac(Fraction(v), ft, mode)[0]


def f2f(a, st, dt, mode="rn", ftz=False, satf=False):
    """cvt between float types: exact or rounded per mode; .sat clamps to [0.0, 1.0] (NaN -> +0.0)"""
    x = decode(a, st, ftz and st == "f32")
    if x.kind == "nan":
        return 0 if satf else NAN
    if satf:
        if x.sign and x.kind != "zero":
            return 0
        if x.kind == "inf" or (x.kind == "fin" and x.mag >= 1):
            return round_frac(Fraction(1), dt)[0]
    if x.kind == "inf":
        return encode_inf(x.sign, dt)
    if x.kind == "zero":
        if satf and x.sign:
            return None  # "clamps the result to [0.0, 1.0]" does not say which zero -0.0 gives
        return x.sign << (WIDTH[dt] - 1)
    v = x.value()
    if ftz and dt == "f32" and rounds_near_normal_boundary(v, dt):
        return None
    return round_frac(v, dt, mode, ftz and dt == "f32")[0]


def f2f_int(a, t, mode, ftz=False):
    """cvt.{rni,rzi,rmi,rpi}.ftype.ftype: round to an integral value in the same format"""
    x = decode(a, t, ftz and t == "f32")
    if x.kind == "nan":
        return NAN
    if x.kind in ("inf", "zero"):
        return (x.sign << (WIDTH[t] - 1)) if x.kind == "zero" else a
    v = x.value()
    fl = v.numerator // v.denominator
    if mode == "rzi":
        n = int(v)
    elif mode == "rmi":
        n = fl
    elif mode == "rpi":
        n = fl if v == fl else fl + 1
    else:
        r = v - fl
        n = fl + 1 if (r > Fraction(1, 2) or (r == Fraction(1, 2) and fl & 1)) else fl
    if n == 0:
        return x.sign << (WIDTH[t] - 1)
    return round_frac(Fraction(n), t)[0]


def i2i(a, st, dt, saturate=False):
    """cvt between integer types: sign- or zero-extend (by the source's signedness) or truncate; .sat clamps the
    source value to the destination range"""
    v = val(a, st)
    return sat(v, dt) if saturate else wrap(v, dt)


# ------------------------------------------------------------------------------------- formatting for .expect
def hexlit(bits, t):
    """a harness literal with bit pattern `bits` at type t"""
    if t == "f32":
        return "0f%08X" % (bits & 0xFFFFFFFF)
    if t == "f64":
        return "0d%016X" % (bits & 0xFFFFFFFFFFFFFFFF)
    return "0x%X" % (bits & mask(t))
