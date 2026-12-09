// zl_libdevice: an open implementation of the `__nv_*` device math library that clang's CUDA headers call
// (__clang_cuda_math.h, __clang_cuda_device_functions.h, declared in __clang_cuda_libdevice_declares.h).
//
// No NVIDIA code, header or binary is used. Semantics follow the documented CUDA Math API behavior and the PTX ISA.
// Sources of the implementations:
//   * LLVM libc's header-only math (libc/shared/math/*.h, Apache-2.0 WITH LLVM-exception) for most transcendental
//     float and double functions, built with LLVM libc's own GPU configuration (see build.sh: skip the accurate pass,
//     small tables, float intermediates where libc has them, no errno / FP exceptions);
//   * clang / NVVM builtins for rounding-mode arithmetic, conversions, approximations and integer operations;
//   * our own code (namespace zlm below) for what libc lacks: erf / erfc / erfcx / erfinv / erfcinv / normcdf(inv)
//     in double, lgamma / tgamma in double, sinpi / cospi in double, acosh / asinh / atanh in double, the Bessel
//     functions, cyl_bessel_i0 / i1, norms, and the SIMD video operations.
//
// Built as bitcode for nvptx64 (build.sh) and linked into device code with -Xclang -mlink-builtin-bitcode. The file
// also compiles for the host (no __NVPTX__) so that the math can be checked against the C library
// (tests/host_check.cpp); the PTX-specific parts are then replaced by portable equivalents.

#include "shared/math/acos.h"
#include "shared/math/acosf.h"
#include "shared/math/acoshf.h"
#include "shared/math/asin.h"
#include "shared/math/asinf.h"
#include "shared/math/asinhf.h"
#include "shared/math/atan.h"
#include "shared/math/atan2.h"
#include "shared/math/atan2f.h"
#include "shared/math/atanf.h"
#include "shared/math/atanhf.h"
#include "shared/math/cbrt.h"
#include "shared/math/cbrtf.h"
#include "shared/math/cos.h"
#include "shared/math/cosf.h"
#include "shared/math/cosh.h"
#include "shared/math/coshf.h"
#include "shared/math/cospif.h"
#include "shared/math/erff.h"
#include "shared/math/exp.h"
#include "shared/math/exp10.h"
#include "shared/math/exp10f.h"
#include "shared/math/exp2.h"
#include "shared/math/exp2f.h"
#include "shared/math/expf.h"
#include "shared/math/expm1.h"
#include "shared/math/expm1f.h"
#include "shared/math/fdim.h"
#include "shared/math/fdimf.h"
#include "shared/math/fmod.h"
#include "shared/math/fmodf.h"
#include "shared/math/frexp.h"
#include "shared/math/frexpf.h"
#include "shared/math/hypot.h"
#include "shared/math/hypotf.h"
#include "shared/math/ilogb.h"
#include "shared/math/ilogbf.h"
#include "shared/math/ldexp.h"
#include "shared/math/ldexpf.h"
#include "shared/math/lgammaf.h"
#include "shared/math/log.h"
#include "shared/math/log10.h"
#include "shared/math/log10f.h"
#include "shared/math/log1p.h"
#include "shared/math/log1pf.h"
#include "shared/math/log2.h"
#include "shared/math/log2f.h"
#include "shared/math/logb.h"
#include "shared/math/logbf.h"
#include "shared/math/logf.h"
#include "shared/math/modf.h"
#include "shared/math/modff.h"
#include "shared/math/nextafter.h"
#include "shared/math/nextafterf.h"
#include "shared/math/pow.h"
#include "shared/math/powf.h"
#include "shared/math/remainder.h"
#include "shared/math/remainderf.h"
#include "shared/math/remquo.h"
#include "shared/math/remquof.h"
#include "shared/math/rsqrtf.h"
#include "shared/math/scalbn.h"
#include "shared/math/scalbnf.h"
#include "shared/math/sin.h"
#include "shared/math/sincos.h"
#include "shared/math/sincosf.h"
#include "shared/math/sinf.h"
#include "shared/math/sinh.h"
#include "shared/math/sinhf.h"
#include "shared/math/sinpif.h"
#include "shared/math/tan.h"
#include "shared/math/tanf.h"
#include "shared/math/tanh.h"
#include "shared/math/tanhf.h"

#define LS LIBC_NAMESPACE::shared
#define ZL extern "C"

typedef unsigned int u32;
typedef unsigned long long u64;
typedef long long i64;

namespace zlm {

template <class T, class F> static inline T bits(F f) { return __builtin_bit_cast(T, f); }
static inline bool isnan_(double x) { return __builtin_isnan(x); }
static inline bool isinf_(double x) { return __builtin_isinf(x); }
static inline double fabs_(double x) { return __builtin_fabs(x); }
static inline double copysign_(double x, double y) { return __builtin_copysign(x, y); }
static inline double sqrt_(double x) { return __builtin_sqrt(x); }
static inline double fma_(double a, double b, double c) { return __builtin_fma(a, b, c); }

constexpr double PI = 3.141592653589793116;          // pi rounded to double
constexpr double PI_LO = 1.2246467991473532e-16;     // pi - PI
constexpr double SQRT_PI = 1.7724538509055160273;
constexpr double TWO_OVER_SQRT_PI = 1.1283791670955125739;
constexpr double TWO_OVER_PI = 0.63661977236758134308;
constexpr double SQRT1_2 = 0.70710678118654757274;   // 1/sqrt(2) rounded to double
constexpr double SQRT1_2_LO = -4.8336466567264567e-17;
constexpr double SQRT2 = 1.4142135623730951455;
constexpr double LN2 = 0.69314718055994530942;
constexpr double EULER_GAMMA = 0.57721566490153286061;
constexpr double LOG_SQRT_2PI = 0.91893853320467274178;  // log(sqrt(2 pi))
constexpr double SQRT_2PI = 2.5066282746310005024;

// ---- sinpi / cospi (double) ------------------------------------------------------------------------------------
// x = n/2 + r with |r| <= 1/4 exactly (|x| < 2^52), then sin / cos of pi r with pi r as a double-double.
static inline void sincospi_d(double x, double *s, double *c) {
  if (isnan_(x) || isinf_(x)) {
    *s = *c = __builtin_nan("");
    return;
  }
  double ax = fabs_(x);
  if (ax >= 4503599627370496.0) { // 2^52: x is an integer (even beyond 2^53)
    *s = copysign_(0.0, x);
    double even = ax >= 9007199254740992.0 ? 0.0 : __builtin_fmod(ax, 2.0);
    *c = even == 0.0 ? 1.0 : -1.0;
    return;
  }
  double n = __builtin_rint(2.0 * x);
  double r = x - 0.5 * n; // exact
  i64 q = (i64)n & 3;
  double hi = PI * r;
  double lo = fma_(PI, r, -hi) + PI_LO * r;
  double sh, ch;
  LS::sincos(hi, &sh, &ch);
  double sr = sh + lo * ch;
  double cr = ch - lo * sh;
  double S, C;
  switch (q) {
  case 0: S = sr; C = cr; break;
  case 1: S = cr; C = -sr; break;
  case 2: S = -sr; C = -cr; break;
  default: S = -cr; C = sr; break;
  }
  if (r == 0.0 && (q == 0 || q == 2))
    S = copysign_(0.0, x); // sinpi(+-n) = +-0
  if (r == 0.0 && (q == 1 || q == 3))
    C = 0.0; // cospi(n + 1/2) = +0
  *s = S;
  *c = C;
}

// ---- erf family (double) ---------------------------------------------------------------------------------------
// exp(-x^2) with the rounding error of x^2 corrected.
static inline double expmx2(double x) {
  double s = x * x;
  double e = fma_(x, x, -s);
  return LS::exp(-s) * (1.0 - e);
}
static inline double expx2(double x) {
  double s = x * x;
  double e = fma_(x, x, -s);
  return LS::exp(s) * (1.0 + e);
}
// erf(x) = 2/sqrt(pi) x exp(-x^2) sum_n (2x^2)^n / (2n+1)!!  (all terms positive: no cancellation); |x| < 2.5
static inline double erf_series(double x) {
  double z = 2.0 * x * x, t = 1.0, s = 1.0;
  for (int n = 1; n < 200; n++) {
    t *= z / (2 * n + 1);
    s += t;
    if (t < 1e-17 * s)
      break;
  }
  return TWO_OVER_SQRT_PI * x * expmx2(x) * s;
}
// erfcx(x) for x >= 0.75: the even part of Laplace's continued fraction (modified Lentz); <= ~150 terms.
static inline double erfcx_cf(double x) {
  if (x > 1e8)
    return 1.0 / (x * SQRT_PI) * (1.0 - 0.5 / (x * x));
  double z = 2.0 * x * x, tiny = 1e-300;
  double f = z + 1.0, C = f, D = 0.0;
  for (int n = 1; n < 400; n++) {
    double a = -(2.0 * n - 1.0) * (2.0 * n), b = z + 4.0 * n + 1.0;
    D = b + a * D;
    if (D == 0.0) D = tiny;
    C = b + a / C;
    if (C == 0.0) C = tiny;
    D = 1.0 / D;
    double d = C * D;
    f *= d;
    if (fabs_(d - 1.0) < 1e-17)
      break;
  }
  return TWO_OVER_SQRT_PI * x / f;
}
static inline double erf_d(double x) {
  if (isnan_(x))
    return x;
  double ax = fabs_(x);
  if (ax < 2.5)
    return erf_series(x);
  if (ax >= 6.0)
    return copysign_(1.0, x);
  return copysign_(1.0 - erfcx_cf(ax) * expmx2(ax), x);
}
static inline double erfc_d(double x) {
  if (isnan_(x))
    return x;
  if (x < 0.75)
    return x > -0.75 ? 1.0 - erf_series(x) : (x < -6.0 ? 2.0 : 2.0 - erfcx_cf(-x) * expmx2(x));
  if (x > 27.3)
    return 0.0;
  return erfcx_cf(x) * expmx2(x);
}
static inline double erfcx_d(double x) {
  if (isnan_(x))
    return x;
  if (x >= 0.75)
    return erfcx_cf(x);
  if (x < -26.7)
    return __builtin_inf();
  if (x > -0.75)
    return expx2(x) * (1.0 - erf_series(x));
  return 2.0 * expx2(x) - erfcx_cf(-x); // erfc(x) = 2 - erfc(-x)
}
// Winitzki's approximation of erfinv from L = log(1 - y^2); relative error ~2e-3, refined by Newton steps.
static inline double winitzki(double L) {
  const double a = 0.147;
  double t = 2.0 / (PI * a) + 0.5 * L;
  return sqrt_(sqrt_(t * t - L / a) - t);
}
// erfcinv for z in (0, 1]: Newton on g(x) = log(erfcx(x)) - x^2 - log(z), g' = -2 / (sqrt(pi) erfcx(x)).
static inline double erfcinv_tail(double z) {
  double lz = LS::log(z);
  double x = winitzki(lz + LS::log(2.0 - z));
  for (int i = 0; i < 6; i++) {
    double ex = erfcx_d(x);
    double g = LS::log(ex) - x * x - lz;
    double dx = g * (SQRT_PI * 0.5 * ex);
    x += dx;
    if (fabs_(dx) <= 1e-17 * x)
      break;
  }
  return x;
}
// erfinv for |y| <= 1/2: Newton on erf(x) - y.
static inline double erfinv_core(double y) {
  double x = fabs_(y) < 1e-5 ? SQRT_PI * 0.5 * y : copysign_(winitzki(LS::log1p(-y * y)), y);
  for (int i = 0; i < 6; i++) {
    double f = erf_d(x) - y;
    double dx = f / (TWO_OVER_SQRT_PI * expmx2(x));
    x -= dx;
    if (fabs_(dx) <= 1e-17 * fabs_(x))
      break;
  }
  return x;
}
static inline double erfcinv_d(double z) {
  if (isnan_(z) || z < 0.0 || z > 2.0)
    return __builtin_nan("");
  if (z == 0.0)
    return __builtin_inf();
  if (z == 2.0)
    return -__builtin_inf();
  if (z > 1.0)
    return -(z >= 1.5 ? erfcinv_tail(2.0 - z) : erfinv_core(z - 1.0)); // 2 - z, z - 1 exact
  if (z >= 0.5)
    return erfinv_core(1.0 - z); // exact
  return erfcinv_tail(z);
}
static inline double erfinv_d(double y) {
  if (isnan_(y) || fabs_(y) > 1.0)
    return __builtin_nan("");
  if (fabs_(y) == 1.0)
    return copysign_(__builtin_inf(), y);
  if (fabs_(y) <= 0.5)
    return erfinv_core(y);
  return copysign_(erfcinv_tail(1.0 - fabs_(y)), y); // 1 - |y| exact
}
static inline double normcdf_d(double x) {
  if (isnan_(x))
    return x;
  double t = -x * SQRT1_2;
  double lo = fma_(-x, SQRT1_2, -t) + (-x) * SQRT1_2_LO;
  double e = erfc_d(t);
  if (fabs_(t) < 27.0)
    e -= TWO_OVER_SQRT_PI * expmx2(t) * lo;
  return 0.5 * e;
}
static inline double normcdfinv_d(double p) { return -SQRT2 * erfcinv_d(2.0 * p); }

// ---- lgamma / tgamma (double) ----------------------------------------------------------------------------------
// lgamma(1 + z) = -gamma z + sum_{k>=2} (-1)^k zeta(k) z^k / k, |z| <= 1/2.
static inline double lgamma1p_series(double z) {
  static constexpr double zeta[16] = {0, 0,
                                      1.6449340668482264365, 1.2020569031595942854, 1.0823232337111381915,
                                      1.0369277551433699263, 1.0173430619844491397, 1.0083492773819228268,
                                      1.0040773561979443394, 1.0020083928260822144, 1.0009945751278180853,
                                      1.0004941886041194646, 1.0002460865533080483, 1.0001227133475784891,
                                      1.0000612481350587048, 1.0000305882363070205};
  double s = 0.0, zk = z; // zk = (-1)^(k-1) z^k after the update below
  double p2 = 0.25, p3 = 1.0 / 9, p4 = 1.0 / 16, p5 = 1.0 / 25, p6 = 1.0 / 36; // n^-k, k = 2
  for (int k = 2; k < 64; k++) {
    zk *= -z;
    // zeta(k) for k >= 16 from its first six terms (the rest is < 7^-16 relative)
    double zt = k < 16 ? zeta[k] : 1.0 + p2 + p3 + p4 + p5 + p6;
    double term = -zk * zt / k; // (-1)^k zeta(k) z^k / k
    s += term;
    if (fabs_(zk) < 1e-18 * fabs_(s) + 1e-300)
      break;
    p2 *= 0.5; p3 *= 1.0 / 3; p4 *= 0.25; p5 *= 0.2; p6 *= 1.0 / 6;
  }
  return -EULER_GAMMA * z + s;
}
// Stirling's series without the leading terms, x >= 10.
static inline double stirling_tail(double x) {
  double r = 1.0 / x, r2 = r * r;
  return r * (1.0 / 12 + r2 * (-1.0 / 360 + r2 * (1.0 / 1260 + r2 * (-1.0 / 1680 +
              r2 * (1.0 / 1188 + r2 * (-691.0 / 360360 + r2 * (1.0 / 156 + r2 * (-3617.0 / 122400))))))));
}
static inline double lgamma_pos(double x) { // x > 0
  if (x < 1e-300)
    return -LS::log(x);
  if (x < 0.5)
    return lgamma1p_series(x) - LS::log(x);
  if (x <= 1.5)
    return lgamma1p_series(x - 1.0);
  if (x <= 2.5) {
    double z = x - 2.0;
    return lgamma1p_series(z) + LS::log1p(z);
  }
  if (x < 10.0) {
    double p = 1.0, y = x;
    while (y > 2.5) {
      y -= 1.0; // exact
      p *= y;
    }
    double z = y - 2.0;
    return lgamma1p_series(z) + LS::log1p(z) + LS::log(p);
  }
  if (x > 2.5e305)
    return __builtin_inf();
  return (x - 0.5) * LS::log(x) - x + LOG_SQRT_2PI + stirling_tail(x);
}
static inline double lgamma_d(double x) {
  if (isnan_(x))
    return x;
  if (isinf_(x))
    return __builtin_inf();
  if (x > 0.0)
    return lgamma_pos(x);
  if (x == 0.0 || x == __builtin_floor(x))
    return __builtin_inf();
  if (x > -1e-300)
    return -LS::log(-x);
  double s, c;
  sincospi_d(x, &s, &c);
  // lgamma(x) = log(pi / |x sinpi(x)|) - lgamma(-x)
  return LS::log(PI / fabs_(x * s)) - lgamma_pos(-x);
}
static inline double tgamma_pos(double x) { // 0 < x <= 171.62...
  if (x < 1.1102230246251565e-16)
    return 1.0 / x - EULER_GAMMA;
  if (x < 0.5)
    return LS::exp(lgamma1p_series(x)) / x;
  if (x <= 1.5)
    return LS::exp(lgamma1p_series(x - 1.0));
  if (x <= 2.5) {
    double z = x - 2.0;
    return LS::exp(lgamma1p_series(z)) * (1.0 + z);
  }
  if (x < 10.0) {
    double p = 1.0, y = x;
    while (y > 2.5) {
      y -= 1.0;
      p *= y;
    }
    double z = y - 2.0;
    return LS::exp(lgamma1p_series(z)) * (1.0 + z) * p;
  }
  double t = LS::pow(x, 0.5 * x - 0.25);
  return t * (t * LS::exp(-x)) * SQRT_2PI * LS::exp(stirling_tail(x));
}
static inline double tgamma_d(double x) {
  if (isnan_(x))
    return x;
  if (x == 0.0)
    return 1.0 / x;
  if (isinf_(x))
    return x > 0 ? x : __builtin_nan("");
  if (x > 0.0)
    return x > 171.62437695630272 ? __builtin_inf() : tgamma_pos(x);
  if (x == __builtin_floor(x))
    return __builtin_nan("");
  if (x > -1.1102230246251565e-16)
    return 1.0 / x - EULER_GAMMA;
  double s, c;
  sincospi_d(x, &s, &c);
  double g = -x > 171.62437695630272 ? __builtin_inf() : tgamma_pos(-x);
  return (-PI / (x * s)) / g; // gamma(x) = -pi / (x sinpi(x) gamma(-x)); underflows to +-0 beyond -171.6
}

// ---- inverse hyperbolics (double) ------------------------------------------------------------------------------
static inline double acosh_d(double x) {
  if (isnan_(x))
    return x;
  if (x < 1.0)
    return __builtin_nan("");
  if (x >= 268435456.0) // 2^28
    return isinf_(x) ? x : LS::log(x) + LN2;
  if (x > 2.0)
    return LS::log(2.0 * x - 1.0 / (x + sqrt_(x * x - 1.0)));
  double t = x - 1.0;
  return LS::log1p(t + sqrt_(2.0 * t + t * t));
}
static inline double asinh_d(double x) {
  double a = fabs_(x);
  if (isnan_(x) || isinf_(x) || a < 3.725290298461914e-09) // 2^-28
    return x;
  double r;
  if (a >= 268435456.0)
    r = LS::log(a) + LN2;
  else if (a > 2.0)
    r = LS::log(2.0 * a + 1.0 / (sqrt_(a * a + 1.0) + a));
  else {
    double t = a * a;
    r = LS::log1p(a + t / (1.0 + sqrt_(1.0 + t)));
  }
  return copysign_(r, x);
}
static inline double atanh_d(double x) {
  double a = fabs_(x);
  if (isnan_(x))
    return x;
  if (a > 1.0)
    return __builtin_nan("");
  if (a == 1.0)
    return copysign_(__builtin_inf(), x);
  if (a < 3.725290298461914e-09)
    return x;
  double r = a < 0.5 ? 0.5 * LS::log1p(2.0 * a + 2.0 * a * a / (1.0 - a)) : 0.5 * LS::log1p(2.0 * a / (1.0 - a));
  return copysign_(r, x);
}

// ---- Bessel functions (double) ---------------------------------------------------------------------------------
// Large x: Hankel's asymptotic expansion. J = sqrt(2/(pi x)) (P cos chi - Q sin chi), Y = ... (P sin chi + Q cos chi)
static inline void hankel(int nu, double x, double *J, double *Y) {
  double mu = 4.0 * nu * nu, P = 1.0, Q = 0.0, a = 1.0, prev = 1e300;
  for (int k = 1; k < 200; k++) {
    a *= (mu - (2.0 * k - 1) * (2.0 * k - 1)) / (k * 8.0 * x);
    double t = fabs_(a);
    if (t > prev)
      break; // asymptotic: stop at the smallest term
    prev = t;
    int m = k & 3; // (-1)^(k/2) for even k on P, (-1)^((k-1)/2) for odd k on Q
    if (m == 0) P += a;
    else if (m == 1) Q += a;
    else if (m == 2) P -= a;
    else Q -= a;
    if (t < 1e-17)
      break;
  }
  double sx, cx;
  LS::sincos(x, &sx, &cx);
  // chi = x - (nu/2 + 1/4) pi
  double cchi, schi;
  int ph = (2 * nu + 1) & 7; // phase in units of pi/4
  // cos(x - ph pi/4) = cos x cos(ph pi/4) + sin x sin(ph pi/4)
  static constexpr double C8[8] = {1, 0.70710678118654752440, 0, -0.70710678118654752440, -1,
                                   -0.70710678118654752440, 0, 0.70710678118654752440};
  double cp = C8[ph], sp = C8[(ph + 6) & 7]; // sin(t) = cos(t - pi/2)
  cchi = cx * cp + sx * sp;
  schi = sx * cp - cx * sp;
  double f = sqrt_(TWO_OVER_PI / x);
  *J = f * (P * cchi - Q * schi);
  *Y = f * (P * schi + Q * cchi);
}
// Miller's backward recurrence for x in (0, 25] with the normalization J0 + 2 sum J2k = 1. Returns J0, J1, Jn and
// the Neumann sums for Y0, Y1:  Y0 = 2/pi (log(x/2) + gamma) J0 - 4/pi sum_{k>=1} (-1)^k J2k / k
//                               Y1 = 2/pi ((log(x/2) + gamma) J1 - J0 / x) + 2/pi sum_{k>=1} (-1)^k (J2k-1 - J2k+1)/k
struct MillerOut { double j0, j1, jn, s0, s1; };
static inline MillerOut miller(double x, int n) {
  double m = x > n ? x : (double)n;
  int N = 2 * (int)((m + 30.0 + 4.0 * sqrt_(m)) * 0.5) + 2;
  double jp1 = 0.0, j = 1e-300; // j_{k+1}, j_k at k = N
  double norm = 0.0, s0 = 0.0, s1 = 0.0, jn = 0.0;
  // accumulate with j_{2k+1} known when visiting even index 2k: s1 needs j_{2k-1} too, so the odd term is added
  // when 2k-1 is reached: s1 = sum_k (-1)^k (j_{2k-1} - j_{2k+1}) / k
  double j_odd_above = 0.0; // j_{2k+1} saved at even index 2k
  for (int k = N; k >= 1; k--) {
    if (k == n)
      jn = j;
    if ((k & 1) == 0) {
      int kk = k / 2;
      double sg = (kk & 1) ? -1.0 : 1.0;
      norm += 2.0 * j;
      s0 += sg * j / kk;
      j_odd_above = jp1;
    } else {
      // k = 2kk - 1 for kk = (k + 1) / 2: term (-1)^kk (j_{2kk-1} - j_{2kk+1}) / kk
      int kk = (k + 1) / 2;
      double sg = (kk & 1) ? -1.0 : 1.0;
      s1 += sg * (j - j_odd_above) / kk;
    }
    double jm1 = (2.0 * k / x) * j - jp1;
    jp1 = j;
    j = jm1;
    if (fabs_(j) > 1e250) {
      j *= 1e-250; jp1 *= 1e-250; norm *= 1e-250; s0 *= 1e-250; s1 *= 1e-250; jn *= 1e-250; j_odd_above *= 1e-250;
    }
  }
  // now j = j_0, jp1 = j_1
  norm += j;
  double inv = 1.0 / norm;
  MillerOut o;
  o.j0 = j * inv;
  o.j1 = jp1 * inv;
  o.jn = (n == 0 ? j : n == 1 ? jp1 : jn) * inv;
  o.s0 = s0 * inv;
  o.s1 = s1 * inv;
  return o;
}
constexpr double BESSEL_ASYMPTOTIC = 25.0;
static inline void bessel01(double x, double *j0, double *j1, double *y0, double *y1) { // x > 0, finite
  if (x >= BESSEL_ASYMPTOTIC) {
    hankel(0, x, j0, y0);
    hankel(1, x, j1, y1);
    return;
  }
  MillerOut o = miller(x, 1);
  *j0 = o.j0;
  *j1 = o.j1;
  double L = LS::log(0.5 * x) + EULER_GAMMA;
  *y0 = TWO_OVER_PI * (L * o.j0) - 2.0 * TWO_OVER_PI * o.s0;
  *y1 = TWO_OVER_PI * (L * o.j1 - o.j0 / x) + TWO_OVER_PI * o.s1;
}
static inline double j0_d(double x) {
  x = fabs_(x);
  if (isnan_(x)) return x;
  if (isinf_(x)) return 0.0;
  if (x < 1e-8) return 1.0 - 0.25 * x * x;
  double j0, j1, y0, y1;
  if (x >= BESSEL_ASYMPTOTIC) { hankel(0, x, &j0, &y0); return j0; }
  return miller(x, 0).j0;
}
static inline double j1_d(double x) {
  double a = fabs_(x);
  if (isnan_(x)) return x;
  if (isinf_(a)) return copysign_(0.0, x);
  if (a < 1e-8) return 0.5 * x;
  double j1, y1;
  if (a >= BESSEL_ASYMPTOTIC) { hankel(1, a, &j1, &y1); return copysign_(1.0, x) * j1; }
  return copysign_(1.0, x) * miller(a, 1).j1;
}
static inline double y0_d(double x) {
  if (isnan_(x)) return x;
  if (x < 0.0) return __builtin_nan("");
  if (x == 0.0) return -__builtin_inf();
  if (isinf_(x)) return 0.0;
  if (x < 1e-150) return TWO_OVER_PI * (LS::log(0.5 * x) + EULER_GAMMA);
  double j0, j1, y0, y1;
  bessel01(x, &j0, &j1, &y0, &y1);
  return y0;
}
static inline double y1_d(double x) {
  if (isnan_(x)) return x;
  if (x < 0.0) return __builtin_nan("");
  if (x == 0.0) return -__builtin_inf();
  if (isinf_(x)) return 0.0;
  if (x < 1e-150) return -TWO_OVER_PI / x;
  double j0, j1, y0, y1;
  bessel01(x, &j0, &j1, &y0, &y1);
  return y1;
}
static inline double jn_d(int n, double x) {
  if (isnan_(x)) return x;
  double sign = 1.0;
  if (n < 0) {
    n = -n;
    if (n & 1) sign = -sign;
  }
  if (x < 0.0) {
    x = -x;
    if (n & 1) sign = -sign;
  }
  if (n == 0) return j0_d(x);
  if (n == 1) return sign * j1_d(x);
  if (isinf_(x) || x == 0.0) return sign * 0.0;
  if (x < 1e-150) return sign * 0.0;
  if ((double)n < x) { // forward recurrence is stable
    double j0, j1, y0, y1;
    if (x >= BESSEL_ASYMPTOTIC) { hankel(0, x, &j0, &y0); hankel(1, x, &j1, &y1); }
    else { MillerOut o = miller(x, 1); j0 = o.j0; j1 = o.j1; }
    for (int k = 1; k < n; k++) {
      double j2 = (2.0 * k / x) * j1 - j0;
      j0 = j1;
      j1 = j2;
    }
    return sign * j1;
  }
  return sign * miller(x, n).jn;
}
static inline double yn_d(int n, double x) {
  if (isnan_(x)) return x;
  double sign = 1.0;
  if (n < 0) {
    n = -n;
    if (n & 1) sign = -1.0;
  }
  if (x < 0.0) return __builtin_nan("");
  if (x == 0.0) return -sign * __builtin_inf();
  if (isinf_(x)) return 0.0;
  if (n == 0) return y0_d(x);
  double y0 = y0_d(x), y1 = y1_d(x);
  for (int k = 1; k < n && !isinf_(y1); k++) {
    double y2 = (2.0 * k / x) * y1 - y0;
    y0 = y1;
    y1 = y2;
  }
  return sign * y1;
}
// Modified Bessel I0 / I1: power series (positive terms) for |x| <= 30, asymptotic expansion beyond.
static inline double bessel_i_asym(int nu, double ax) {
  double mu = 4.0 * nu * nu, s = 1.0, a = 1.0, prev = 1e300;
  for (int k = 1; k < 100; k++) {
    a *= -(mu - (2.0 * k - 1) * (2.0 * k - 1)) / (k * 8.0 * ax);
    double t = fabs_(a);
    if (t > prev) break;
    prev = t;
    s += a;
    if (t < 1e-17) break;
  }
  double h = LS::exp(0.5 * ax);
  return h * (h * s / sqrt_(2.0 * PI * ax));
}
static inline double i0_d(double x) {
  double ax = fabs_(x);
  if (isnan_(x)) return ax;
  if (ax > 30.0) return bessel_i_asym(0, ax);
  double q = 0.25 * x * x, t = 1.0, s = 1.0;
  for (int k = 1; k < 200; k++) {
    t *= q / ((double)k * k);
    s += t;
    if (t < 1e-17 * s) break;
  }
  return s;
}
static inline double i1_d(double x) {
  double ax = fabs_(x);
  if (isnan_(x)) return x;
  if (ax > 30.0) return copysign_(bessel_i_asym(1, ax), x);
  double q = 0.25 * x * x, t = 1.0, s = 1.0;
  for (int k = 1; k < 200; k++) {
    t *= q / ((double)k * (k + 1));
    s += t;
    if (t < 1e-17 * s) break;
  }
  return 0.5 * x * s;
}

// ---- norms -----------------------------------------------------------------------------------------------------
// sqrt(sum a_i^2) scaled by a power of two of the largest magnitude (exact scaling); inf beats NaN (as hypot).
static inline float fabs_t(float x) { return __builtin_fabsf(x); }
static inline double fabs_t(double x) { return __builtin_fabs(x); }
static inline float fma_t(float a, float b, float c) { return __builtin_fmaf(a, b, c); }
static inline double fma_t(double a, double b, double c) { return __builtin_fma(a, b, c); }
static inline float sqrt_t(float x) { return __builtin_sqrtf(x); }
static inline double sqrt_t(double x) { return __builtin_sqrt(x); }
static inline int ilogb_t(float x) { return LS::ilogbf(x); }
static inline int ilogb_t(double x) { return LS::ilogb(x); }
static inline float ldexp_t(float x, int e) { return LS::ldexpf(x, e); }
static inline double ldexp_t(double x, int e) { return LS::ldexp(x, e); }
template <class T> static inline T norm_scaled(int n, const T *a) {
  T m = 0;
  bool nan = false;
  for (int i = 0; i < n; i++) {
    T v = fabs_t(a[i]);
    if (__builtin_isinf(v)) return (T)__builtin_inff();
    if (v != v) nan = true;
    else if (v > m) m = v;
  }
  if (nan) return (T)__builtin_nanf("");
  if (m == 0) return 0;
  int e = ilogb_t(m);
  T sum = 0;
  for (int i = 0; i < n; i++) {
    T v = ldexp_t(a[i], -e);
    sum = fma_t(v, v, sum);
  }
  return ldexp_t(sqrt_t(sum), e);
}

// ---- SIMD video operations (PTX vadd2 / vavrg4 / ... semantics; PTX-formalization's Sail model) -----------------
template <int W> struct lane {
  static constexpr int N = 32 / W;
  static constexpr u32 M = (W == 16) ? 0xffffu : 0xffu;
  static constexpr int SMAX = (W == 16) ? 32767 : 127;
  static constexpr int SMIN = (W == 16) ? -32768 : -128;
  static int s(u32 v, int i) { return (int)((v >> (i * W)) & M) - ((((v >> (i * W)) & M) >> (W - 1)) ? (1 << W) : 0); }
  static u32 u(u32 v, int i) { return (v >> (i * W)) & M; }
  static int clamp_s(int v) { return v < SMIN ? SMIN : v > SMAX ? SMAX : v; }
};
template <int W, class F> static inline u32 map2(u32 a, u32 b, F f) {
  u32 r = 0;
  for (int i = 0; i < lane<W>::N; i++)
    r |= ((u32)f(lane<W>::s(a, i), lane<W>::s(b, i), lane<W>::u(a, i), lane<W>::u(b, i)) & lane<W>::M) << (i * W);
  return r;
}
template <int W, class F> static inline int sum2(u32 a, u32 b, F f) {
  int r = 0;
  for (int i = 0; i < lane<W>::N; i++)
    r += f(lane<W>::s(a, i), lane<W>::s(b, i), lane<W>::u(a, i), lane<W>::u(b, i));
  return r;
}

} // namespace zlm

// ---- Single precision without double precision ----
// Apple GPUs have no binary64: these binary32 functions use only binary32 operations (fma included), where LLVM
// libc's versions compute in double. Our own code. The polynomials are Taylor series or Chebyshev interpolants we
// fitted (in u = 1/x for erfcx), evaluated with Clenshaw's recurrence. Errors against the double precision C library
// (tests/float_only_check.cpp): within 2 ulp, 3 for the inverse hyperbolic functions.
namespace zlf {
static inline unsigned bits(float x) { return __builtin_bit_cast(unsigned, x); }
static inline float flt(unsigned u) { return __builtin_bit_cast(float, u); }
static inline float fabs_(float x) { return __builtin_fabsf(x); }
static inline float fma_(float a, float b, float c) { return __builtin_fmaf(a, b, c); }
static inline float sqrt_(float x) { return __builtin_sqrtf(x); }
static inline bool isnan_(float x) { return x != x; }
static inline bool isinf_(float x) { return fabs_(x) == __builtin_inff(); }
static inline float ldexp2_(float x, int e) {
  // x * 2^e for e in [-252, 254], in two exact steps
  int h = e / 2;
  return x * flt((unsigned)(127 + h) << 23) * flt((unsigned)(127 + e - h) << 23);
}
static const float LN2_HI = 6.93145751953125e-1f, LN2_LO = 1.42860676e-6f; // LN2_HI has 9 trailing zero bits
static const float INV_LN2 = 1.44269502e+0f;

template <int N> static inline float clenshaw(const float (&c)[N], float y) {
  float b1 = 0.0f, b2 = 0.0f;
  for (int j = N - 1; j >= 1; j--) {
    float t = fma_(2.0f * y, b1, c[j] - b2);
    b2 = b1;
    b1 = t;
  }
  return fma_(y, b1, c[0] - b2);
}

// with the low part of c[0]
template <int N> static inline float clenshaw(const float (&c)[N], float c0lo, float y) {
  float b1 = 0.0f, b2 = 0.0f;
  for (int j = N - 1; j >= 1; j--) {
    float t = fma_(2.0f * y, b1, c[j] - b2);
    b2 = b1;
    b1 = t;
  }
  return fma_(y, b1, (c[0] - b2) + c0lo);
}

// x = 2^e (1 + f), 1 + f in [sqrt(1/2), sqrt(2)): log(1 + f) = f - hfsq + s (hfsq + R(s^2)), s = f / (2 + f),
// R the atanh series 2z/3 + 2z^2/5 + ... (|s| < 0.1716: five terms leave 2e-11)
struct LogParts {
  float e, f, hfsq, sr; // log(x) = e ln2 + f - hfsq + sr
};
static inline LogParts logParts(float x) {
  unsigned ix = bits(x);
  int k = 0;
  if (ix < 0x00800000u) { // subnormal
    x *= 16777216.0f;
    ix = bits(x);
    k = -24;
  }
  int e = (int)(ix - 0x3f3504f3u) >> 23; // the exponent of x / sqrt(1/2)
  float m = flt(ix - ((unsigned)e << 23));
  float f = m - 1.0f;
  float s = f / (2.0f + f), z = s * s;
  float R = z * fma_(z, fma_(z, fma_(z, fma_(z, 2.0f / 11, 2.0f / 9), 2.0f / 7), 2.0f / 5), 2.0f / 3);
  float hfsq = 0.5f * f * f;
  return {(float)(e + k), f, hfsq, s * (hfsq + R)};
}
static inline float logSpecial(float x, bool &done) {
  done = true;
  if (isnan_(x)) return x;
  if (x < 0.0f) return __builtin_nanf("");
  if (x == 0.0f) return -__builtin_inff();
  if (isinf_(x)) return x;
  done = false;
  return 0.0f;
}
static inline float logf(float x) {
  bool done;
  float r = logSpecial(x, done);
  if (done) return r;
  LogParts p = logParts(x);
  return fma_(p.e, LN2_HI, (p.f - (p.hfsq - (p.sr + p.e * LN2_LO))));
}
static inline float log2f(float x) {
  bool done;
  float r = logSpecial(x, done);
  if (done) return r;
  LogParts p = logParts(x);
  float l = p.f - (p.hfsq - p.sr);
  // l / ln2 as l * (INV_LN2 + 1.925963e-8)
  return p.e + fma_(l, INV_LN2, l * 1.92596299e-8f);
}
static inline float log10f(float x) {
  bool done;
  float r = logSpecial(x, done);
  if (done) return r;
  LogParts p = logParts(x);
  float l = p.f - (p.hfsq - p.sr);
  const float L2_HI = 3.01025391e-1f, L2_LO = 4.60503907e-6f, IL10_HI = 4.34294462e-1f, IL10_LO = 1.29680432e-8f;
  return fma_(p.e, L2_HI, fma_(l, IL10_HI, fma_(l, IL10_LO, p.e * L2_LO)));
}
static inline float log1pf(float x) {
  if (isnan_(x) || x == __builtin_inff()) return x;
  if (x == -1.0f) return -__builtin_inff();
  if (x < -1.0f) return __builtin_nanf("");
  if (fabs_(x) < 0x1p-24f) return x;
  float u = 1.0f + x;
  // log(1 + x) = log(u) + (x - (u - 1)) / u, u - 1 exact
  float c = (x - (u - 1.0f)) / u;
  LogParts p = logParts(u);
  return fma_(p.e, LN2_HI, (p.f - (p.hfsq - (p.sr + fma_(p.e, LN2_LO, c)))));
}

// expm1(r), |r| <= 1/2: Taylor to r^9 / 9! (leaves 3e-9 relative)
static inline float expm1Poly(float r) {
  float p = fma_(r, 1.0f / 362880, 1.0f / 40320);
  p = fma_(r, p, 1.0f / 5040);
  p = fma_(r, p, 1.0f / 720);
  p = fma_(r, p, 1.0f / 120);
  p = fma_(r, p, 1.0f / 24);
  p = fma_(r, p, 1.0f / 6);
  p = fma_(r, p, 0.5f);
  return fma_(r * r, p, r);
}
static inline float expm1f(float x) {
  if (isnan_(x)) return x;
  if (x > 88.7228394f) return __builtin_inff();
  if (x < -17.3286800f) return -1.0f;
  if (fabs_(x) < 0x1p-25f) return x;
  if (fabs_(x) <= 0.5f) return expm1Poly(x);
  float k = __builtin_rintf(x * INV_LN2);
  float r = fma_(-k, LN2_LO, fma_(-k, LN2_HI, x)); // k LN2_HI exact
  float p = expm1Poly(r);
  int ki = (int)k;
  if (ki <= -2) return fma_(ldexp2_(1.0f, ki), p + 1.0f, -1.0f);
  if (ki <= 24) {
    float t = ldexp2_(1.0f, ki);
    return fma_(t, p, t - 1.0f); // t - 1 exact
  }
  // 2^k (p + 1 - 2^-k), 2^-k folded into p (below its ulp)
  float t = ldexp2_(1.0f, ki - 1);
  return 2.0f * fma_(t, p - ldexp2_(1.0f, -ki), t);
}
static const float TANH_SMALL[6] = {9.537369013e-01f, -4.494464397e-02f, 1.280390425e-03f, -3.695235500e-05f,
                                   1.067871267e-06f, -3.083885147e-08f};
static inline float tanhf(float x) {
  float a = fabs_(x);
  if (isnan_(x)) return x;
  if (a < 0x1p-12f) return x;
  // tanh(x) / x in t = x^2 on [0, 0.3025]
  if (a < 0.55f) return x * clenshaw(TANH_SMALL, fma_(x * (2.0f / 0.3025f), x, -1.0f));
  if (a > 9.01091290f) return __builtin_copysignf(1.0f, x);
  float t = expm1f(2.0f * a);
  return __builtin_copysignf(t / (t + 2.0f), x);
}
// e^a / 2 for a >= 88: 2 e^(a - 2 LN2_HI) (a - 2 LN2_HI exact) (1 - 2 LN2_LO), rounded once before the exact doubling
static inline float expHalf(float a, float (*expf)(float)) {
  if (a > 89.5f) return __builtin_inff();
  float e = expf(a - 2.0f * LN2_HI);
  return 2.0f * fma_(e, -2.0f * LN2_LO, e);
}
static inline float sinhf(float x, float (*expf)(float)) {
  float a = fabs_(x);
  if (isnan_(x) || a < 0x1p-12f) return x;
  float r;
  if (a < 1.0f) {
    float t = expm1f(a);
    r = 0.5f * (t + t / (t + 1.0f));
  } else if (a < 88.0f) {
    float e = expf(a);
    r = 0.5f * e - 0.5f / e;
  } else
    r = expHalf(a, expf);
  return __builtin_copysignf(r, x);
}
static inline float coshf(float x, float (*expf)(float)) {
  float a = fabs_(x);
  if (isnan_(x)) return a;
  if (a < 88.0f) {
    float e = expf(a);
    return 0.5f * e + 0.5f / e;
  }
  return expHalf(a, expf);
}

// x^y = exp(y log x), log x in two floats
static inline bool isInt(float y) { return __builtin_truncf(y) == y; }
static inline bool isOddInt(float y) {
  return isInt(y) && fabs_(y) < 16777216.0f && ((int)y & 1);
}
static inline float powf(float x, float y, float (*expf)(float)) {
  if (y == 0.0f || x == 1.0f) return 1.0f;
  if (isnan_(x) || isnan_(y)) return x + y;
  float ax = fabs_(x);
  if (isinf_(y)) {
    if (ax == 1.0f) return 1.0f;
    return (ax < 1.0f) == (y < 0.0f) ? __builtin_inff() : 0.0f;
  }
  bool odd = isOddInt(y);
  if (x == 0.0f || isinf_(x)) {
    float r = (x == 0.0f) == (y < 0.0f) ? __builtin_inff() : 0.0f;
    return odd ? __builtin_copysignf(r, x) : r;
  }
  if (x < 0.0f && !isInt(y)) return __builtin_nanf("");
  LogParts p = logParts(ax);
  // log ax = e LN2_HI + f - hfsq + s (hfsq + R) in two floats: hfsq = f^2 / 2 and s = f / (2 + f) with their errors
  float f = p.f, hf = 0.5f * f;
  float hfsq = hf * f, hfsqErr = fma_(hf, f, -hfsq);
  float d = 2.0f + f, dErr = (2.0f - d) + f;
  float s = f / d, sLo = (fma_(-s, d, f) - s * dErr) / d;
  float z = s * s;
  float R = z * fma_(z, fma_(z, fma_(z, fma_(z, 2.0f / 11, 2.0f / 9), 2.0f / 7), 2.0f / 5), 2.0f / 3);
  float w = hfsq + R, wErr = (hfsq - w) + R + hfsqErr; // R < hfsq
  float sw = s * w, swErr = fma_(s, w, -sw) + fma_(s, wErr, sLo * w);
  float a = f - hfsq;
  float aErr = (f - a) - hfsq - hfsqErr; // |hfsq| < |f|
  float t = p.e * LN2_HI;
  float h = t + a;
  float hErr = fabs_(t) >= fabs_(a) ? (t - h) + a : (a - h) + t;
  float h2 = h + sw;
  float h2Err = fabs_(h) >= fabs_(sw) ? (h - h2) + sw : (sw - h2) + h;
  float l = h2Err + hErr + aErr + swErr + p.e * LN2_LO;
  float lh = h2 + l, ll = l - (lh - h2);
  // y log ax
  float zh = y * lh;
  float zl = fma_(y, lh, -zh) + y * ll;
  float r;
  if (zh > 89.0f) r = __builtin_inff();
  else if (zh < -103.972084f) r = 0.0f;
  else if (zh > 88.0f) {
    // e^(zh + zl) = 2 e^(zh - ln2 + zl), zh - LN2_HI exact
    float e = expf(zh - LN2_HI);
    r = 2.0f * fma_(e, zl - LN2_LO, e);
  } else {
    r = expf(zh);
    r = fma_(r, zl, r);
  }
  return x < 0.0f && odd ? -r : r;
}
static inline float powif(float x, int n, float (*expf)(float)) {
  float r = powf(fabs_(x), (float)n, expf);
  return (n & 1) && x < 0.0f ? -r : (n == 0 ? 1.0f : r);
}

// erf: |x| < 1, x P(x^2); erfc(x) = exp(-x^2) erfcx(x), erfcx fitted on [0.5, 2] in x and x erfcx(x) on [2, 10.1] in 1/x
// erf(x) = x (K + t Q(t)), t = x^2 in [0, 1]; erfcx(x) on [0.5, 2] in x, x erfcx(x) on [2, 10.1] in 1/x
static const float ERF_Q[6] = {-3.283568919e-01f, 4.510484636e-02f, -2.540757414e-03f, 1.189956893e-04f,
                               -4.739880751e-06f, 1.636670959e-07f};
static const float K_HI = 1.128379226e+00f, K_LO = -5.863538277e-08f; // 2 / sqrt(pi)
static const float ERFCX_A[11] = {4.006822407e-01f, -1.739558727e-01f, 3.383702412e-02f, -6.032263394e-03f,
                                  1.000274089e-03f, -1.558965305e-04f, 2.301444329e-05f, -3.237542160e-06f,
                                  4.360690014e-07f, -5.644553269e-08f, 6.949047560e-09f};
static const float ERFCX_A_LO = 1.233942104e-08f;
static const float ERFCX_C[9] = {5.389260650e-01f, -2.573514357e-02f, -2.786738100e-03f, 4.024390364e-04f,
                                 -1.235717536e-05f, -3.542314062e-06f, 6.541212088e-07f, -3.780329649e-08f,
                                 -5.804424053e-09f};
static const float ERFCX_C_LO = 1.806437844e-08f;
static inline float erfSmall(float x) {
  float t = x * x;
  return fma_(x, K_HI, x * fma_(t, clenshaw(ERF_Q, fma_(2.0f * x, x, -1.0f)), K_LO));
}
// erfc(x) for x >= 0.5 (0 past 10.1)
static inline float erfcPos(float x, float (*expf)(float)) {
  if (x > 10.1f) return 0.0f;
  float cx = x <= 2.0f ? clenshaw(ERFCX_A, ERFCX_A_LO, (2.0f * x - 2.5f) * (1.0f / 1.5f))
                       : clenshaw(ERFCX_C, ERFCX_C_LO, (2.0f / x - (0.5f + 0.0990099013f)) * (1.0f / (0.5f - 0.0990099013f)));
  // exp(-x^2) with x^2 in two floats
  float xx = x * x, xe = fma_(x, x, -xx);
  float e = expf(-xx);
  e = fma_(e, -xe, e);
  if (x <= 2.0f) return e * cx;
  // e (cx / x), the quotient in two floats
  float q = cx / x, qe = fma_(-q, x, cx) / x;
  return fma_(e, q, e * qe);
}
static inline float erff(float x, float (*expf)(float)) {
  float a = fabs_(x);
  if (isnan_(x)) return x;
  if (a < 1.0f) return erfSmall(x);
  if (a > 3.92f) return __builtin_copysignf(1.0f, x);
  return __builtin_copysignf(1.0f - erfcPos(a, expf), x);
}
static inline float erfcf(float x, float (*expf)(float)) {
  if (isnan_(x)) return x;
  if (x < -3.92f) return 2.0f;
  if (fabs_(x) < 0.5f) return 1.0f - erfSmall(x);
  float c = erfcPos(fabs_(x), expf);
  return x < 0.0f ? 2.0f - c : c;
}

// asin(x) = x + x t Q(t), t = x^2, for |x| <= 1/2 (Q fitted on [0, 1/4]); beyond, with s = sqrt((1 - |x|) / 2)
// (1 - |x| exact) in two floats, asin |x| = pi/2 - 2 asin(s)
static const float ASIN_Q[6] = {1.772653461e-01f, 1.103943959e-02f, 4.619131505e-04f, 2.226440483e-05f,
                                1.165955155e-06f, 6.426019183e-08f};
static const float PIO2_HI = 1.57079637e+0f, PIO2_LO = -4.37113883e-8f, PI_HI = 3.14159274e+0f, PI_LO = -8.74227766e-8f;
// asin(x) - x
static inline float asinTail(float x) {
  float t = x * x;
  return x * t * clenshaw(ASIN_Q, fma_(8.0f, t, -1.0f));
}
static inline float twoSumHi(float a, float b, float &err) {
  float s = a + b;
  float bb = s - a;
  err = (a - (s - bb)) + (b - bb);
  return s;
}
// 2 asin(s) for s = sqrt(z): hi + lo
static inline float twiceAsinSqrt(float z, float &lo) {
  float s = sqrt_(z);
  float sErr = fma_(-s, s, z) / (2.0f * s);
  lo = 2.0f * (sErr + asinTail(s));
  return 2.0f * s;
}
static inline float asinf(float x) {
  float a = fabs_(x);
  if (isnan_(x)) return x;
  if (a > 1.0f) return __builtin_nanf("");
  if (a < 0x1p-12f) return x;
  if (a <= 0.5f) return x + asinTail(x);
  float lo, hi = twiceAsinSqrt(0.5f * (1.0f - a), lo), e;
  float h = twoSumHi(PIO2_HI, -hi, e);
  return __builtin_copysignf(h + (e + (PIO2_LO - lo)), x);
}
static inline float acosf(float x) {
  float a = fabs_(x), e;
  if (isnan_(x)) return x;
  if (a > 1.0f) return __builtin_nanf("");
  if (a <= 0.5f) {
    float h = twoSumHi(PIO2_HI, -x, e);
    return h + (e + (PIO2_LO - asinTail(x)));
  }
  float lo, hi = twiceAsinSqrt(0.5f * (1.0f - a), lo);
  if (x > 0.0f) return hi + lo;
  float h = twoSumHi(PI_HI, -hi, e);
  return h + (e + (PI_LO - lo));
}
static inline float asinhf(float x) {
  float a = fabs_(x), r;
  if (isnan_(x) || isinf_(x) || a < 0x1p-12f) return x;
  if (a > 4096.0f) r = logf(a) + 6.93147182e-1f;
  else if (a > 2.0f) r = logf(2.0f * a + 1.0f / (sqrt_(fma_(a, a, 1.0f)) + a));
  else r = log1pf(a + a * a / (1.0f + sqrt_(fma_(a, a, 1.0f))));
  return __builtin_copysignf(r, x);
}
static inline float acoshf(float x) {
  if (isnan_(x)) return x;
  if (x < 1.0f) return __builtin_nanf("");
  if (isinf_(x)) return x;
  if (x > 4096.0f) return logf(x) + 6.93147182e-1f;
  if (x > 2.0f) return logf(2.0f * x - 1.0f / (x + sqrt_(fma_(x, x, -1.0f))));
  float t = x - 1.0f;
  return log1pf(t + sqrt_(fma_(t, t, 2.0f * t)));
}
static inline float atanhf(float x) {
  float a = fabs_(x);
  if (isnan_(x) || a < 0x1p-12f) return x;
  if (a > 1.0f) return __builtin_nanf("");
  if (a == 1.0f) return __builtin_copysignf(__builtin_inff(), x);
  float r = a < 0.5f ? 0.5f * log1pf(2.0f * a + 2.0f * a * a / (1.0f - a)) : 0.5f * log1pf(2.0f * a / (1.0f - a));
  return __builtin_copysignf(r, x);
}

static inline float cbrtf(float x) {
  if (isnan_(x) || isinf_(x) || x == 0.0f) return x;
  float a = fabs_(x);
  float scale = 1.0f;
  if (a < 0x1p-100f) {
    a *= 0x1p+120f;
    scale = 0x1p-40f;
  }
  float r = flt(bits(a) / 3 + 0x2a5137a0u); // within a few percent
  for (int i = 0; i < 3; i++)
    r = r - (r * r * r - a) / (3.0f * r * r);
  // last step on the residual in two floats: r^3 - a = (r^2 r - a), r^2 with its error
  float r2 = r * r, r2e = fma_(r, r, -r2);
  float res = fma_(r2, r, -a) + r2e * r;
  r = r - res / (3.0f * r2);
  return __builtin_copysignf(r * scale, x);
}
static inline float hypotf(float x, float y) {
  float a = fabs_(x), b = fabs_(y);
  if (isinf_(a) || isinf_(b)) return __builtin_inff();
  if (isnan_(a) || isnan_(b)) return a + b;
  float hi = a > b ? a : b, lo = a > b ? b : a;
  if (hi == 0.0f) return 0.0f;
  // scale by a power of two near 1 / hi
  int e = (int)((bits(hi) >> 23) & 0xff) - 127;
  if (e < -126) e = -126;
  float s = ldexp2_(1.0f, -e), hs = hi * s, ls = lo * s;
  return ldexp2_(sqrt_(fma_(hs, hs, ls * ls)), e);
}
// sin(pi x), cos(pi x): x = n/2 + r, |r| <= 1/4 (exact), sin(pi r) = r (pi + t Sq(t)), cos(pi r) = 1 + t Cq(t),
// t = r^2, the corrections fitted on [0, 1/16]
static const float SINPI_Q[4] = {-5.088891983e+00f, 7.853154093e-02f, -2.888737945e-04f, 6.197324751e-07f};
static const float COSPI_Q[4] = {-4.809905529e+00f, 1.242535785e-01f, -6.412969087e-04f, 1.770976382e-06f};
static inline void sincospiParts(float x, int &n, float &sr, float &cr) {
  float k = __builtin_rintf(2.0f * x);
  float r = fma_(k, -0.5f, x);
  n = (int)(long long)k & 3;
  float t = r * r, y = fma_(32.0f, t, -1.0f);
  sr = fma_(r, PI_HI, r * fma_(t, clenshaw(SINPI_Q, y), PI_LO));
  cr = fma_(t, clenshaw(COSPI_Q, y), 1.0f);
}
static inline float sinpif(float x) {
  if (isnan_(x) || isinf_(x)) return __builtin_nanf("");
  if (fabs_(x) >= 8388608.0f) return __builtin_copysignf(0.0f, x); // integers
  int n;
  float s, c;
  sincospiParts(x, n, s, c);
  float r = n == 0 ? s : n == 1 ? c : n == 2 ? -s : -c;
  return r == 0.0f ? __builtin_copysignf(0.0f, x) : r;
}
static inline float cospif(float x) {
  if (isnan_(x) || isinf_(x)) return __builtin_nanf("");
  if (fabs_(x) >= 16777216.0f) return 1.0f; // even integers
  int n;
  float s, c;
  sincospiParts(x, n, s, c);
  float r = n == 0 ? c : n == 1 ? -s : n == 2 ? -c : s;
  return r == 0.0f ? 0.0f : r;
}
} // namespace zlf

using namespace zlm;

// =================================================================================================================
// Integer operations
// =================================================================================================================
ZL int __nv_abs(int a) { return a < 0 ? (int)(0u - (u32)a) : a; }
ZL long long __nv_llabs(long long a) { return a < 0 ? (i64)(0ull - (u64)a) : a; }
ZL int __nv_max(int a, int b) { return a > b ? a : b; }
ZL int __nv_min(int a, int b) { return a < b ? a : b; }
ZL unsigned int __nv_umax(unsigned int a, unsigned int b) { return a > b ? a : b; }
ZL unsigned int __nv_umin(unsigned int a, unsigned int b) { return a < b ? a : b; }
ZL long long __nv_llmax(long long a, long long b) { return a > b ? a : b; }
ZL long long __nv_llmin(long long a, long long b) { return a < b ? a : b; }
ZL unsigned long long __nv_ullmax(unsigned long long a, unsigned long long b) { return a > b ? a : b; }
ZL unsigned long long __nv_ullmin(unsigned long long a, unsigned long long b) { return a < b ? a : b; }
ZL int __nv_brev(int a) { return (int)__builtin_bitreverse32((u32)a); }
ZL long long __nv_brevll(long long a) { return (i64)__builtin_bitreverse64((u64)a); }
ZL int __nv_clz(int a) { return a == 0 ? 32 : __builtin_clz((u32)a); }
ZL int __nv_clzll(long long a) { return a == 0 ? 64 : __builtin_clzll((u64)a); }
ZL int __nv_ffs(int a) { return __builtin_ffs(a); }
ZL int __nv_ffsll(long long a) { return __builtin_ffsll(a); }
ZL int __nv_popc(unsigned int a) { return __builtin_popcount(a); }
ZL int __nv_popcll(unsigned long long a) { return __builtin_popcountll(a); }
ZL int __nv_byte_perm(int x, int y, int s) {
  u64 v = ((u64)(u32)y << 32) | (u32)x;
  u32 r = 0;
  for (int i = 0; i < 4; i++)
    r |= (u32)((v >> (8 * ((s >> (4 * i)) & 7))) & 0xff) << (8 * i);
  return (int)r;
}
ZL int __nv_hadd(int a, int b) { return (int)(((i64)a + b) >> 1); }
ZL int __nv_rhadd(int a, int b) { return (int)(((i64)a + b + 1) >> 1); }
ZL int __nv_uhadd(unsigned int a, unsigned int b) { return (int)(u32)(((u64)a + b) >> 1); }
ZL unsigned int __nv_urhadd(unsigned int a, unsigned int b) { return (u32)(((u64)a + b + 1) >> 1); }
ZL int __nv_mul24(int a, int b) {
  i64 x = (i64)((int)((u32)a << 8) >> 8), y = (i64)((int)((u32)b << 8) >> 8);
  return (int)(u32)(u64)(x * y);
}
ZL unsigned int __nv_umul24(unsigned int a, unsigned int b) { return (a & 0xffffffu) * (b & 0xffffffu); }
ZL int __nv_mulhi(int a, int b) { return (int)(((i64)a * b) >> 32); }
ZL unsigned int __nv_umulhi(unsigned int a, unsigned int b) { return (u32)(((u64)a * b) >> 32); }
#if defined(__NVPTX__)
ZL long long __nv_mul64hi(long long a, long long b) { return __nvvm_mulhi_ll(a, b); }
ZL unsigned long long __nv_umul64hi(unsigned long long a, unsigned long long b) { return __nvvm_mulhi_ull(a, b); }
#else
ZL long long __nv_mul64hi(long long a, long long b) { return (i64)(((__int128)a * b) >> 64); }
ZL unsigned long long __nv_umul64hi(unsigned long long a, unsigned long long b) {
  return (u64)(((unsigned __int128)a * b) >> 64);
}
#endif
ZL int __nv_sad(int a, int b, int c) { return (int)((a > b ? (u32)a - (u32)b : (u32)b - (u32)a) + (u32)c); }
ZL unsigned int __nv_usad(unsigned int a, unsigned int b, unsigned int c) { return (a > b ? a - b : b - a) + c; }

// =================================================================================================================
// SIMD video operations: 2 x 16-bit and 4 x 8-bit lanes
// =================================================================================================================
#define ZL_V(NAME, W, EXPR)                                                                                            \
  ZL int NAME(int a, int b) {                                                                                         \
    return (int)map2<W>((u32)a, (u32)b, [](int sa, int sb, u32 ua, u32 ub) -> u32 {                                 \
      (void)sa; (void)sb; (void)ua; (void)ub;                                                                       \
      return (u32)(EXPR);                                                                                            \
    });                                                                                                              \
  }
#define ZL_V1(NAME, W, EXPR)                                                                                           \
  ZL int NAME(int a) {                                                                                                \
    return (int)map2<W>((u32)a, 0u, [](int sa, int, u32 ua, u32) -> u32 {                                            \
      (void)sa; (void)ua;                                                                                            \
      return (u32)(EXPR);                                                                                            \
    });                                                                                                              \
  }
#define ZL_VBOTH(NAME, EXPR) ZL_V(NAME##2, 16, EXPR) ZL_V(NAME##4, 8, EXPR)
ZL_V1(__nv_vabs2, 16, sa < 0 ? -sa : sa)
ZL_V1(__nv_vabs4, 8, sa < 0 ? -sa : sa)
ZL_V1(__nv_vabsss2, 16, sa < 0 ? (sa == -32768 ? 32767 : -sa) : sa)
ZL_V1(__nv_vabsss4, 8, sa < 0 ? (sa == -128 ? 127 : -sa) : sa)
ZL_V1(__nv_vneg2, 16, -sa)
ZL_V1(__nv_vneg4, 8, -sa)
ZL_V1(__nv_vnegss2, 16, sa == -32768 ? 32767 : -sa)
ZL_V1(__nv_vnegss4, 8, sa == -128 ? 127 : -sa)
ZL_VBOTH(__nv_vabsdiffs, sa > sb ? sa - sb : sb - sa)
ZL_VBOTH(__nv_vabsdiffu, ua > ub ? ua - ub : ub - ua)
ZL_VBOTH(__nv_vadd, ua + ub)
ZL_VBOTH(__nv_vsub, ua - ub)
ZL_V(__nv_vaddss2, 16, lane<16>::clamp_s(sa + sb))
ZL_V(__nv_vaddss4, 8, lane<8>::clamp_s(sa + sb))
ZL_V(__nv_vsubss2, 16, lane<16>::clamp_s(sa - sb))
ZL_V(__nv_vsubss4, 8, lane<8>::clamp_s(sa - sb))
ZL_V(__nv_vaddus2, 16, ua + ub > 0xffffu ? 0xffffu : ua + ub)
ZL_V(__nv_vaddus4, 8, ua + ub > 0xffu ? 0xffu : ua + ub)
ZL_VBOTH(__nv_vsubus, ua > ub ? ua - ub : 0u)
ZL_VBOTH(__nv_vavgs, (sa + sb) >= 0 ? (sa + sb + 1) >> 1 : (sa + sb) >> 1)
ZL_VBOTH(__nv_vavgu, (ua + ub + 1) >> 1)
ZL_VBOTH(__nv_vhaddu, (ua + ub) >> 1)
ZL_VBOTH(__nv_vmaxs, sa > sb ? sa : sb)
ZL_VBOTH(__nv_vmaxu, ua > ub ? ua : ub)
ZL_VBOTH(__nv_vmins, sa < sb ? sa : sb)
ZL_VBOTH(__nv_vminu, ua < ub ? ua : ub)
ZL_VBOTH(__nv_vcmpeq, ua == ub ? 0xffffffffu : 0u)
ZL_VBOTH(__nv_vcmpne, ua != ub ? 0xffffffffu : 0u)
ZL_VBOTH(__nv_vcmpges, sa >= sb ? 0xffffffffu : 0u)
ZL_VBOTH(__nv_vcmpgts, sa > sb ? 0xffffffffu : 0u)
ZL_VBOTH(__nv_vcmples, sa <= sb ? 0xffffffffu : 0u)
ZL_VBOTH(__nv_vcmplts, sa < sb ? 0xffffffffu : 0u)
ZL_VBOTH(__nv_vcmpgeu, ua >= ub ? 0xffffffffu : 0u)
ZL_VBOTH(__nv_vcmpgtu, ua > ub ? 0xffffffffu : 0u)
ZL_VBOTH(__nv_vcmpleu, ua <= ub ? 0xffffffffu : 0u)
ZL_VBOTH(__nv_vcmpltu, ua < ub ? 0xffffffffu : 0u)
ZL_VBOTH(__nv_vseteq, ua == ub ? 1u : 0u)
ZL_VBOTH(__nv_vsetne, ua != ub ? 1u : 0u)
ZL_VBOTH(__nv_vsetges, sa >= sb ? 1u : 0u)
ZL_VBOTH(__nv_vsetgts, sa > sb ? 1u : 0u)
ZL_VBOTH(__nv_vsetles, sa <= sb ? 1u : 0u)
ZL_VBOTH(__nv_vsetlts, sa < sb ? 1u : 0u)
ZL_VBOTH(__nv_vsetgeu, ua >= ub ? 1u : 0u)
ZL_VBOTH(__nv_vsetgtu, ua > ub ? 1u : 0u)
ZL_VBOTH(__nv_vsetleu, ua <= ub ? 1u : 0u)
ZL_VBOTH(__nv_vsetltu, ua < ub ? 1u : 0u)
ZL int __nv_vsads2(int a, int b) { return sum2<16>((u32)a, (u32)b, [](int sa, int sb, u32, u32) { return sa > sb ? sa - sb : sb - sa; }); }
ZL int __nv_vsads4(int a, int b) { return sum2<8>((u32)a, (u32)b, [](int sa, int sb, u32, u32) { return sa > sb ? sa - sb : sb - sa; }); }
ZL int __nv_vsadu2(int a, int b) { return sum2<16>((u32)a, (u32)b, [](int, int, u32 ua, u32 ub) { return (int)(ua > ub ? ua - ub : ub - ua); }); }
ZL int __nv_vsadu4(int a, int b) { return sum2<8>((u32)a, (u32)b, [](int, int, u32 ua, u32 ub) { return (int)(ua > ub ? ua - ub : ub - ua); }); }

// =================================================================================================================
// Bit reinterpretation, classification
// =================================================================================================================
ZL int __nv_float_as_int(float x) { return bits<int>(x); }
ZL unsigned int __nv_float_as_uint(float x) { return bits<u32>(x); }
ZL float __nv_int_as_float(int x) { return bits<float>(x); }
ZL float __nv_uint_as_float(unsigned int x) { return bits<float>(x); }
ZL unsigned long long __nv_double_as_longlong(double x) { return bits<u64>(x); }
ZL double __nv_longlong_as_double(long long x) { return bits<double>(x); }
ZL int __nv_double2hiint(double x) { return (int)(bits<u64>(x) >> 32); }
ZL int __nv_double2loint(double x) { return (int)(u32)bits<u64>(x); }
ZL double __nv_hiloint2double(int hi, int lo) { return bits<double>(((u64)(u32)hi << 32) | (u32)lo); }
ZL int __nv_finitef(float x) { return __builtin_isfinite(x); }
ZL int __nv_isfinited(double x) { return __builtin_isfinite(x); }
ZL int __nv_isinff(float x) { return __builtin_isinf(x); }
ZL int __nv_isinfd(double x) { return __builtin_isinf(x); }
ZL int __nv_isnanf(float x) { return __builtin_isnan(x); }
ZL int __nv_isnand(double x) { return __builtin_isnan(x); }
ZL int __nv_signbitf(float x) { return __builtin_signbit(x); }
ZL int __nv_signbitd(double x) { return __builtin_signbit(x); }
ZL float __nv_copysignf(float x, float y) { return __builtin_copysignf(x, y); }
ZL double __nv_copysign(double x, double y) { return __builtin_copysign(x, y); }

// nan("n-char-sequence"): the sequence's integer value (C's strtoull, base 0) as the payload of a quiet NaN.
static inline u64 nan_payload(const signed char *p) {
  u64 v = 0, base = 10;
  if (!p) return 0;
  if (p[0] == '0' && (p[1] == 'x' || p[1] == 'X')) { base = 16; p += 2; }
  else if (p[0] == '0') { base = 8; p++; }
  for (;; p++) {
    int c = *p, d;
    if (c >= '0' && c <= '9') d = c - '0';
    else if (c >= 'a' && c <= 'f') d = c - 'a' + 10;
    else if (c >= 'A' && c <= 'F') d = c - 'A' + 10;
    else break;
    if ((u64)d >= base) return 0; // not a valid sequence: plain NaN
    v = v * base + d;
  }
  return *p == 0 ? v : 0;
}
ZL double __nv_nan(const signed char *tag) { return bits<double>(0x7ff8000000000000ull | (nan_payload(tag) & 0x7ffffffffffffull)); }
ZL float __nv_nanf(const signed char *tag) { return bits<float>(0x7fc00000u | (u32)(nan_payload(tag) & 0x3fffffu)); }

// =================================================================================================================
// Rounding-mode arithmetic, conversions (PTX: rn / rz / rm = rd / rp = ru)
// =================================================================================================================
#if defined(__NVPTX__)
ZL float __nv_fadd_rn(float a, float b) { return __nvvm_add_rn_f(a, b); }
ZL float __nv_fadd_rz(float a, float b) { return __nvvm_add_rz_f(a, b); }
ZL float __nv_fadd_rd(float a, float b) { return __nvvm_add_rm_f(a, b); }
ZL float __nv_fadd_ru(float a, float b) { return __nvvm_add_rp_f(a, b); }
// a - b = a + (-b) exactly in every rounding mode
ZL float __nv_fsub_rn(float a, float b) { return __nvvm_add_rn_f(a, -b); }
ZL float __nv_fsub_rz(float a, float b) { return __nvvm_add_rz_f(a, -b); }
ZL float __nv_fsub_rd(float a, float b) { return __nvvm_add_rm_f(a, -b); }
ZL float __nv_fsub_ru(float a, float b) { return __nvvm_add_rp_f(a, -b); }
ZL float __nv_fmul_rn(float a, float b) { return __nvvm_mul_rn_f(a, b); }
ZL float __nv_fmul_rz(float a, float b) { return __nvvm_mul_rz_f(a, b); }
ZL float __nv_fmul_rd(float a, float b) { return __nvvm_mul_rm_f(a, b); }
ZL float __nv_fmul_ru(float a, float b) { return __nvvm_mul_rp_f(a, b); }
ZL float __nv_fdiv_rn(float a, float b) { return __nvvm_div_rn_f(a, b); }
ZL float __nv_fdiv_rz(float a, float b) { return __nvvm_div_rz_f(a, b); }
ZL float __nv_fdiv_rd(float a, float b) { return __nvvm_div_rm_f(a, b); }
ZL float __nv_fdiv_ru(float a, float b) { return __nvvm_div_rp_f(a, b); }
ZL float __nv_frcp_rn(float a) { return __nvvm_rcp_rn_f(a); }
ZL float __nv_frcp_rz(float a) { return __nvvm_rcp_rz_f(a); }
ZL float __nv_frcp_rd(float a) { return __nvvm_rcp_rm_f(a); }
ZL float __nv_frcp_ru(float a) { return __nvvm_rcp_rp_f(a); }
ZL float __nv_fsqrt_rn(float a) { return __nvvm_sqrt_rn_f(a); }
ZL float __nv_fsqrt_rz(float a) { return __nvvm_sqrt_rz_f(a); }
ZL float __nv_fsqrt_rd(float a) { return __nvvm_sqrt_rm_f(a); }
ZL float __nv_fsqrt_ru(float a) { return __nvvm_sqrt_rp_f(a); }
ZL float __nv_fmaf_rn(float a, float b, float c) { return __nvvm_fma_rn_f(a, b, c); }
ZL float __nv_fmaf_rz(float a, float b, float c) { return __nvvm_fma_rz_f(a, b, c); }
ZL float __nv_fmaf_rd(float a, float b, float c) { return __nvvm_fma_rm_f(a, b, c); }
ZL float __nv_fmaf_ru(float a, float b, float c) { return __nvvm_fma_rp_f(a, b, c); }
ZL float __nv_fmaf_ieee_rn(float a, float b, float c) { return __nvvm_fma_rn_f(a, b, c); }
ZL float __nv_fmaf_ieee_rz(float a, float b, float c) { return __nvvm_fma_rz_f(a, b, c); }
ZL float __nv_fmaf_ieee_rd(float a, float b, float c) { return __nvvm_fma_rm_f(a, b, c); }
ZL float __nv_fmaf_ieee_ru(float a, float b, float c) { return __nvvm_fma_rp_f(a, b, c); }
ZL double __nv_dadd_rn(double a, double b) { return __nvvm_add_rn_d(a, b); }
ZL double __nv_dadd_rz(double a, double b) { return __nvvm_add_rz_d(a, b); }
ZL double __nv_dadd_rd(double a, double b) { return __nvvm_add_rm_d(a, b); }
ZL double __nv_dadd_ru(double a, double b) { return __nvvm_add_rp_d(a, b); }
ZL double __nv_dsub_rn(double a, double b) { return __nvvm_add_rn_d(a, -b); }
ZL double __nv_dsub_rz(double a, double b) { return __nvvm_add_rz_d(a, -b); }
ZL double __nv_dsub_rd(double a, double b) { return __nvvm_add_rm_d(a, -b); }
ZL double __nv_dsub_ru(double a, double b) { return __nvvm_add_rp_d(a, -b); }
ZL double __nv_dmul_rn(double a, double b) { return __nvvm_mul_rn_d(a, b); }
ZL double __nv_dmul_rz(double a, double b) { return __nvvm_mul_rz_d(a, b); }
ZL double __nv_dmul_rd(double a, double b) { return __nvvm_mul_rm_d(a, b); }
ZL double __nv_dmul_ru(double a, double b) { return __nvvm_mul_rp_d(a, b); }
ZL double __nv_ddiv_rn(double a, double b) { return __nvvm_div_rn_d(a, b); }
ZL double __nv_ddiv_rz(double a, double b) { return __nvvm_div_rz_d(a, b); }
ZL double __nv_ddiv_rd(double a, double b) { return __nvvm_div_rm_d(a, b); }
ZL double __nv_ddiv_ru(double a, double b) { return __nvvm_div_rp_d(a, b); }
ZL double __nv_drcp_rn(double a) { return __nvvm_rcp_rn_d(a); }
ZL double __nv_drcp_rz(double a) { return __nvvm_rcp_rz_d(a); }
ZL double __nv_drcp_rd(double a) { return __nvvm_rcp_rm_d(a); }
ZL double __nv_drcp_ru(double a) { return __nvvm_rcp_rp_d(a); }
ZL double __nv_dsqrt_rn(double a) { return __nvvm_sqrt_rn_d(a); }
ZL double __nv_dsqrt_rz(double a) { return __nvvm_sqrt_rz_d(a); }
ZL double __nv_dsqrt_rd(double a) { return __nvvm_sqrt_rm_d(a); }
ZL double __nv_dsqrt_ru(double a) { return __nvvm_sqrt_rp_d(a); }
ZL double __nv_fma_rn(double a, double b, double c) { return __nvvm_fma_rn_d(a, b, c); }
ZL double __nv_fma_rz(double a, double b, double c) { return __nvvm_fma_rz_d(a, b, c); }
ZL double __nv_fma_rd(double a, double b, double c) { return __nvvm_fma_rm_d(a, b, c); }
ZL double __nv_fma_ru(double a, double b, double c) { return __nvvm_fma_rp_d(a, b, c); }
// conversions
ZL float __nv_double2float_rn(double x) { return __nvvm_d2f_rn(x); }
ZL float __nv_double2float_rz(double x) { return __nvvm_d2f_rz(x); }
ZL float __nv_double2float_rd(double x) { return __nvvm_d2f_rm(x); }
ZL float __nv_double2float_ru(double x) { return __nvvm_d2f_rp(x); }
ZL int __nv_double2int_rn(double x) { return __nvvm_d2i_rn(x); }
ZL int __nv_double2int_rz(double x) { return __nvvm_d2i_rz(x); }
ZL int __nv_double2int_rd(double x) { return __nvvm_d2i_rm(x); }
ZL int __nv_double2int_ru(double x) { return __nvvm_d2i_rp(x); }
ZL unsigned int __nv_double2uint_rn(double x) { return __nvvm_d2ui_rn(x); }
ZL unsigned int __nv_double2uint_rz(double x) { return __nvvm_d2ui_rz(x); }
ZL unsigned int __nv_double2uint_rd(double x) { return __nvvm_d2ui_rm(x); }
ZL unsigned int __nv_double2uint_ru(double x) { return __nvvm_d2ui_rp(x); }
ZL long long __nv_double2ll_rn(double x) { return __nvvm_d2ll_rn(x); }
ZL long long __nv_double2ll_rz(double x) { return __nvvm_d2ll_rz(x); }
ZL long long __nv_double2ll_rd(double x) { return __nvvm_d2ll_rm(x); }
ZL long long __nv_double2ll_ru(double x) { return __nvvm_d2ll_rp(x); }
ZL unsigned long long __nv_double2ull_rn(double x) { return __nvvm_d2ull_rn(x); }
ZL unsigned long long __nv_double2ull_rz(double x) { return __nvvm_d2ull_rz(x); }
ZL unsigned long long __nv_double2ull_rd(double x) { return __nvvm_d2ull_rm(x); }
ZL unsigned long long __nv_double2ull_ru(double x) { return __nvvm_d2ull_rp(x); }
ZL int __nv_float2int_rn(float x) { return __nvvm_f2i_rn(x); }
ZL int __nv_float2int_rz(float x) { return __nvvm_f2i_rz(x); }
ZL int __nv_float2int_rd(float x) { return __nvvm_f2i_rm(x); }
ZL int __nv_float2int_ru(float x) { return __nvvm_f2i_rp(x); }
ZL unsigned int __nv_float2uint_rn(float x) { return __nvvm_f2ui_rn(x); }
ZL unsigned int __nv_float2uint_rz(float x) { return __nvvm_f2ui_rz(x); }
ZL unsigned int __nv_float2uint_rd(float x) { return __nvvm_f2ui_rm(x); }
ZL unsigned int __nv_float2uint_ru(float x) { return __nvvm_f2ui_rp(x); }
ZL long long __nv_float2ll_rn(float x) { return __nvvm_f2ll_rn(x); }
ZL long long __nv_float2ll_rz(float x) { return __nvvm_f2ll_rz(x); }
ZL long long __nv_float2ll_rd(float x) { return __nvvm_f2ll_rm(x); }
ZL long long __nv_float2ll_ru(float x) { return __nvvm_f2ll_rp(x); }
ZL unsigned long long __nv_float2ull_rn(float x) { return __nvvm_f2ull_rn(x); }
ZL unsigned long long __nv_float2ull_rz(float x) { return __nvvm_f2ull_rz(x); }
ZL unsigned long long __nv_float2ull_rd(float x) { return __nvvm_f2ull_rm(x); }
ZL unsigned long long __nv_float2ull_ru(float x) { return __nvvm_f2ull_rp(x); }
ZL float __nv_int2float_rn(int x) { return __nvvm_i2f_rn(x); }
ZL float __nv_int2float_rz(int x) { return __nvvm_i2f_rz(x); }
ZL float __nv_int2float_rd(int x) { return __nvvm_i2f_rm(x); }
ZL float __nv_int2float_ru(int x) { return __nvvm_i2f_rp(x); }
ZL float __nv_uint2float_rn(unsigned int x) { return __nvvm_ui2f_rn(x); }
ZL float __nv_uint2float_rz(unsigned int x) { return __nvvm_ui2f_rz(x); }
ZL float __nv_uint2float_rd(unsigned int x) { return __nvvm_ui2f_rm(x); }
ZL float __nv_uint2float_ru(unsigned int x) { return __nvvm_ui2f_rp(x); }
ZL float __nv_ll2float_rn(long long x) { return __nvvm_ll2f_rn(x); }
ZL float __nv_ll2float_rz(long long x) { return __nvvm_ll2f_rz(x); }
ZL float __nv_ll2float_rd(long long x) { return __nvvm_ll2f_rm(x); }
ZL float __nv_ll2float_ru(long long x) { return __nvvm_ll2f_rp(x); }
ZL float __nv_ull2float_rn(unsigned long long x) { return __nvvm_ull2f_rn(x); }
ZL float __nv_ull2float_rz(unsigned long long x) { return __nvvm_ull2f_rz(x); }
ZL float __nv_ull2float_rd(unsigned long long x) { return __nvvm_ull2f_rm(x); }
ZL float __nv_ull2float_ru(unsigned long long x) { return __nvvm_ull2f_rp(x); }
ZL double __nv_ll2double_rn(long long x) { return __nvvm_ll2d_rn(x); }
ZL double __nv_ll2double_rz(long long x) { return __nvvm_ll2d_rz(x); }
ZL double __nv_ll2double_rd(long long x) { return __nvvm_ll2d_rm(x); }
ZL double __nv_ll2double_ru(long long x) { return __nvvm_ll2d_rp(x); }
ZL double __nv_ull2double_rn(unsigned long long x) { return __nvvm_ull2d_rn(x); }
ZL double __nv_ull2double_rz(unsigned long long x) { return __nvvm_ull2d_rz(x); }
ZL double __nv_ull2double_rd(unsigned long long x) { return __nvvm_ull2d_rm(x); }
ZL double __nv_ull2double_ru(unsigned long long x) { return __nvvm_ull2d_rp(x); }
// llrint / llround: PTX's saturating conversions
ZL long long __nv_llrint(double x) { return __nvvm_d2ll_rn(x); }
ZL long long __nv_llrintf(float x) { return __nvvm_f2ll_rn(x); }
ZL long long __nv_llround(double x) { return __nvvm_d2ll_rz(__builtin_round(x)); }
ZL long long __nv_llroundf(float x) { return __nvvm_f2ll_rz(__builtin_roundf(x)); }
// approximations (--use_fast_math / __sinf etc.): PTX's .approx instructions
ZL float __nv_fast_sinf(float x) { return __nvvm_sin_approx_f(x); }
ZL float __nv_fast_cosf(float x) { return __nvvm_cos_approx_f(x); }
ZL void __nv_fast_sincosf(float x, float *s, float *c) { *s = __nvvm_sin_approx_f(x); *c = __nvvm_cos_approx_f(x); }
ZL float __nv_fast_tanf(float x) { return __nvvm_div_approx_f(__nvvm_sin_approx_f(x), __nvvm_cos_approx_f(x)); }
ZL float __nv_fast_expf(float x) { return __nvvm_ex2_approx_f(x * 1.4426950408889634f); }
ZL float __nv_fast_exp10f(float x) { return __nvvm_ex2_approx_f(x * 3.3219280948873622f); }
ZL float __nv_fast_log2f(float x) { return __nvvm_lg2_approx_f(x); }
ZL float __nv_fast_logf(float x) { return __nvvm_lg2_approx_f(x) * 0.69314718055994531f; }
ZL float __nv_fast_log10f(float x) { return __nvvm_lg2_approx_f(x) * 0.30102999566398120f; }
ZL float __nv_fast_powf(float x, float y) { return __nvvm_ex2_approx_f(y * __nvvm_lg2_approx_f(x)); }
ZL float __nv_fast_fdividef(float x, float y) { return __nvvm_div_approx_f(x, y); }
ZL float __nv_rsqrtf(float x) { return __nvvm_rsqrt_approx_f(x); } // rsqrt.approx.f32: within CUDA's 2 ulp
ZL double __nv_rcp64h(double x) { return __nvvm_rcp_approx_ftz_d(x); }
ZL float __nv_saturatef(float x) { return __nvvm_fmin_f(__nvvm_fmax_f(x, 0.0f), 1.0f); } // NaN -> 0
#else
// Host stand-ins (round to nearest; enough for the host check of the math functions).
#define H2(N, T, E) ZL T N##_rn(T a, T b) { return E; } ZL T N##_rz(T a, T b) { return E; } \
                    ZL T N##_rd(T a, T b) { return E; } ZL T N##_ru(T a, T b) { return E; }
H2(__nv_fadd, float, a + b) H2(__nv_fsub, float, a - b) H2(__nv_fmul, float, a * b) H2(__nv_fdiv, float, a / b)
H2(__nv_dadd, double, a + b) H2(__nv_dsub, double, a - b) H2(__nv_dmul, double, a * b) H2(__nv_ddiv, double, a / b)
ZL long long __nv_llrint(double x) { return (i64)__builtin_rint(x); }
ZL long long __nv_llrintf(float x) { return (i64)__builtin_rintf(x); }
ZL long long __nv_llround(double x) { return (i64)__builtin_round(x); }
ZL long long __nv_llroundf(float x) { return (i64)__builtin_roundf(x); }
ZL float __nv_rsqrtf(float x) { return 1.0f / __builtin_sqrtf(x); }
ZL float __nv_saturatef(float x) { return x > 0.0f ? (x < 1.0f ? x : 1.0f) : 0.0f; }
#endif
ZL double __nv_int2double_rn(int x) { return (double)x; }
ZL double __nv_uint2double_rn(unsigned int x) { return (double)x; }
ZL unsigned short __nv_float2half_rn(float x) { return bits<unsigned short>((_Float16)x); }
ZL float __nv_half2float(unsigned short h) { return (float)bits<_Float16>(h); }

// =================================================================================================================
// Simple float / double functions
// =================================================================================================================
ZL float __nv_fabsf(float x) { return __builtin_fabsf(x); }
ZL double __nv_fabs(double x) { return __builtin_fabs(x); }
ZL float __nv_ceilf(float x) { return __builtin_ceilf(x); }
ZL double __nv_ceil(double x) { return __builtin_ceil(x); }
ZL float __nv_floorf(float x) { return __builtin_floorf(x); }
ZL double __nv_floor(double x) { return __builtin_floor(x); }
ZL float __nv_truncf(float x) { return __builtin_truncf(x); }
ZL double __nv_trunc(double x) { return __builtin_trunc(x); }
ZL float __nv_roundf(float x) { return __builtin_roundf(x); }
ZL double __nv_round(double x) { return __builtin_round(x); }
ZL float __nv_rintf(float x) { return __builtin_rintf(x); }
ZL double __nv_rint(double x) { return __builtin_rint(x); }
ZL float __nv_nearbyintf(float x) { return __builtin_rintf(x); }
ZL double __nv_nearbyint(double x) { return __builtin_rint(x); }
ZL float __nv_fmaxf(float a, float b) { return __builtin_fmaxf(a, b); }
ZL double __nv_fmax(double a, double b) { return __builtin_fmax(a, b); }
ZL float __nv_fminf(float a, float b) { return __builtin_fminf(a, b); }
ZL double __nv_fmin(double a, double b) { return __builtin_fmin(a, b); }
ZL float __nv_fmaf(float a, float b, float c) { return __builtin_fmaf(a, b, c); }
ZL double __nv_fma(double a, double b, double c) { return __builtin_fma(a, b, c); }
ZL float __nv_sqrtf(float x) { return __builtin_sqrtf(x); }   // sqrt.rn.f32
ZL double __nv_sqrt(double x) { return __builtin_sqrt(x); }   // sqrt.rn.f64
ZL float __nv_frsqrt_rn(float x) { return LS::rsqrtf(x); }    // correctly rounded
ZL double __nv_rsqrt(double x) { return 1.0 / __builtin_sqrt(x); } // two roundings: < 1 ulp
ZL float __nv_fdimf(float a, float b) { return LS::fdimf(a, b); }
ZL double __nv_fdim(double a, double b) { return LS::fdim(a, b); }
ZL float __nv_fmodf(float a, float b) { return LS::fmodf(a, b); }
ZL double __nv_fmod(double a, double b) { return LS::fmod(a, b); }
ZL float __nv_remainderf(float a, float b) { return LS::remainderf(a, b); }
ZL double __nv_remainder(double a, double b) { return LS::remainder(a, b); }
ZL float __nv_remquof(float a, float b, int *q) { return LS::remquof(a, b, q); }
ZL double __nv_remquo(double a, double b, int *q) { return LS::remquo(a, b, q); }
ZL float __nv_frexpf(float x, int *e) { return LS::frexpf(x, e); }
ZL double __nv_frexp(double x, int *e) { return LS::frexp(x, e); }
ZL float __nv_ldexpf(float x, int e) { return LS::ldexpf(x, e); }
ZL double __nv_ldexp(double x, int e) { return LS::ldexp(x, e); }
ZL float __nv_scalbnf(float x, int e) { return LS::scalbnf(x, e); }
ZL double __nv_scalbn(double x, int e) { return LS::scalbn(x, e); }
ZL int __nv_ilogbf(float x) { return LS::ilogbf(x); }
ZL int __nv_ilogb(double x) { return LS::ilogb(x); }
ZL float __nv_logbf(float x) { return LS::logbf(x); }
ZL double __nv_logb(double x) { return LS::logb(x); }
ZL float __nv_modff(float x, float *i) { return LS::modff(x, i); }
ZL double __nv_modf(double x, double *i) { return LS::modf(x, i); }
ZL float __nv_nextafterf(float a, float b) { return LS::nextafterf(a, b); }
ZL double __nv_nextafter(double a, double b) { return LS::nextafter(a, b); }

// =================================================================================================================
// Transcendental functions (LLVM libc)
// =================================================================================================================
ZL float __nv_sinf(float x) { return LS::sinf(x); }
ZL float __nv_cosf(float x) { return LS::cosf(x); }
ZL float __nv_tanf(float x) { return LS::tanf(x); }
ZL void __nv_sincosf(float x, float *s, float *c) { *s = LS::sinf(x); *c = LS::cosf(x); }
ZL float __nv_sinpif(float x) { return zlf::sinpif(x); }
ZL float __nv_cospif(float x) { return zlf::cospif(x); }
ZL void __nv_sincospif(float x, float *s, float *c) { *s = zlf::sinpif(x); *c = zlf::cospif(x); }
ZL float __nv_asinf(float x) { return zlf::asinf(x); }
ZL float __nv_acosf(float x) { return zlf::acosf(x); }
ZL float __nv_atanf(float x) { return LS::atanf(x); }
ZL float __nv_atan2f(float y, float x) { return LS::atan2f(y, x); }
ZL float __nv_sinhf(float x) { return zlf::sinhf(x, LS::expf); }
ZL float __nv_coshf(float x) { return zlf::coshf(x, LS::expf); }
ZL float __nv_tanhf(float x) { return zlf::tanhf(x); }
ZL float __nv_asinhf(float x) { return zlf::asinhf(x); }
ZL float __nv_acoshf(float x) { return zlf::acoshf(x); }
ZL float __nv_atanhf(float x) { return zlf::atanhf(x); }
ZL float __nv_expf(float x) { return LS::expf(x); }
ZL float __nv_exp2f(float x) { return LS::exp2f(x); }
ZL float __nv_exp10f(float x) { return LS::exp10f(x); }
ZL float __nv_expm1f(float x) { return zlf::expm1f(x); }
ZL float __nv_logf(float x) { return zlf::logf(x); }
ZL float __nv_log2f(float x) { return zlf::log2f(x); }
ZL float __nv_log10f(float x) { return zlf::log10f(x); }
ZL float __nv_log1pf(float x) { return zlf::log1pf(x); }
ZL float __nv_powf(float x, float y) { return zlf::powf(x, y, LS::expf); }
ZL float __nv_cbrtf(float x) { return zlf::cbrtf(x); }
ZL float __nv_rcbrtf(float x) { return 1.0f / zlf::cbrtf(x); }
ZL float __nv_hypotf(float x, float y) { return zlf::hypotf(x, y); }
ZL float __nv_rhypotf(float x, float y) { return 1.0f / zlf::hypotf(x, y); }
ZL float __nv_erff(float x) { return zlf::erff(x, LS::expf); }
ZL float __nv_lgammaf(float x) { return LS::lgammaf(x); }

ZL double __nv_sin(double x) { return LS::sin(x); }
ZL double __nv_cos(double x) { return LS::cos(x); }
ZL double __nv_tan(double x) { return LS::tan(x); }
ZL void __nv_sincos(double x, double *s, double *c) { LS::sincos(x, s, c); }
ZL double __nv_asin(double x) { return LS::asin(x); }
ZL double __nv_acos(double x) { return LS::acos(x); }
ZL double __nv_atan(double x) { return LS::atan(x); }
ZL double __nv_atan2(double y, double x) { return LS::atan2(y, x); }
ZL double __nv_sinh(double x) { return LS::sinh(x); }
ZL double __nv_cosh(double x) { return LS::cosh(x); }
ZL double __nv_tanh(double x) { return LS::tanh(x); }
ZL double __nv_exp(double x) { return LS::exp(x); }
ZL double __nv_exp2(double x) { return LS::exp2(x); }
ZL double __nv_exp10(double x) { return LS::exp10(x); }
ZL double __nv_expm1(double x) { return LS::expm1(x); }
ZL double __nv_log(double x) { return LS::log(x); }
ZL double __nv_log2(double x) { return LS::log2(x); }
ZL double __nv_log10(double x) { return LS::log10(x); }
ZL double __nv_log1p(double x) { return LS::log1p(x); }
ZL double __nv_pow(double x, double y) { return LS::pow(x, y); }
ZL double __nv_cbrt(double x) { return LS::cbrt(x); }
ZL double __nv_rcbrt(double x) { return 1.0 / LS::cbrt(x); }
ZL double __nv_hypot(double x, double y) { return LS::hypot(x, y); }
ZL double __nv_rhypot(double x, double y) { return 1.0 / LS::hypot(x, y); }
ZL double __nv_powi(double x, int n) { return LS::pow(x, (double)n); }
ZL float __nv_powif(float x, int n) { return zlf::powif(x, n, LS::expf); }

// =================================================================================================================
// Our own implementations (namespace zlm)
// =================================================================================================================
ZL double __nv_sinpi(double x) { double s, c; sincospi_d(x, &s, &c); return s; }
ZL double __nv_cospi(double x) { double s, c; sincospi_d(x, &s, &c); return c; }
ZL void __nv_sincospi(double x, double *s, double *c) { sincospi_d(x, s, c); }
ZL double __nv_asinh(double x) { return asinh_d(x); }
ZL double __nv_acosh(double x) { return acosh_d(x); }
ZL double __nv_atanh(double x) { return atanh_d(x); }
ZL double __nv_erf(double x) { return erf_d(x); }
ZL double __nv_erfc(double x) { return erfc_d(x); }
ZL double __nv_erfcx(double x) { return erfcx_d(x); }
ZL double __nv_erfinv(double x) { return erfinv_d(x); }
ZL double __nv_erfcinv(double x) { return erfcinv_d(x); }
ZL double __nv_normcdf(double x) { return normcdf_d(x); }
ZL double __nv_normcdfinv(double x) { return normcdfinv_d(x); }
ZL double __nv_lgamma(double x) { return lgamma_d(x); }
ZL double __nv_tgamma(double x) { return tgamma_d(x); }
ZL double __nv_j0(double x) { return j0_d(x); }
ZL double __nv_j1(double x) { return j1_d(x); }
ZL double __nv_jn(int n, double x) { return jn_d(n, x); }
ZL double __nv_y0(double x) { return y0_d(x); }
ZL double __nv_y1(double x) { return y1_d(x); }
ZL double __nv_yn(int n, double x) { return yn_d(n, x); }
ZL double __nv_cyl_bessel_i0(double x) { return i0_d(x); }
ZL double __nv_cyl_bessel_i1(double x) { return i1_d(x); }
// Float versions computed in double and rounded (accurate, but doubles are emulated on AGX: slow).
ZL float __nv_erfcf(float x) { return zlf::erfcf(x, LS::expf); }
ZL float __nv_erfcxf(float x) { return (float)erfcx_d(x); }
ZL float __nv_erfinvf(float x) { return (float)erfinv_d(x); }
ZL float __nv_erfcinvf(float x) { return (float)erfcinv_d(x); }
ZL float __nv_normcdff(float x) { return (float)normcdf_d(x); }
ZL float __nv_normcdfinvf(float x) { return (float)normcdfinv_d(x); }
ZL float __nv_tgammaf(float x) { return (float)tgamma_d(x); }
ZL float __nv_j0f(float x) { return (float)j0_d(x); }
ZL float __nv_j1f(float x) { return (float)j1_d(x); }
ZL float __nv_jnf(int n, float x) { return (float)jn_d(n, x); }
ZL float __nv_y0f(float x) { return (float)y0_d(x); }
ZL float __nv_y1f(float x) { return (float)y1_d(x); }
ZL float __nv_ynf(int n, float x) { return (float)yn_d(n, x); }
ZL float __nv_cyl_bessel_i0f(float x) { return (float)i0_d(x); }
ZL float __nv_cyl_bessel_i1f(float x) { return (float)i1_d(x); }
// norms
ZL double __nv_norm3d(double a, double b, double c) { double v[3] = {a, b, c}; return norm_scaled(3, v); }
ZL double __nv_norm4d(double a, double b, double c, double d) { double v[4] = {a, b, c, d}; return norm_scaled(4, v); }
ZL double __nv_rnorm3d(double a, double b, double c) { double v[3] = {a, b, c}; return 1.0 / norm_scaled(3, v); }
ZL double __nv_rnorm4d(double a, double b, double c, double d) { double v[4] = {a, b, c, d}; return 1.0 / norm_scaled(4, v); }
ZL double __nv_norm(int n, const double *a) { return norm_scaled(n, a); }
ZL double __nv_rnorm(int n, const double *a) { return 1.0 / norm_scaled(n, a); }
ZL float __nv_norm3df(float a, float b, float c) { float v[3] = {a, b, c}; return norm_scaled(3, v); }
ZL float __nv_norm4df(float a, float b, float c, float d) { float v[4] = {a, b, c, d}; return norm_scaled(4, v); }
ZL float __nv_rnorm3df(float a, float b, float c) { float v[3] = {a, b, c}; return 1.0f / norm_scaled(3, v); }
ZL float __nv_rnorm4df(float a, float b, float c, float d) { float v[4] = {a, b, c, d}; return 1.0f / norm_scaled(4, v); }
ZL float __nv_normf(int n, const float *a) { return norm_scaled(n, a); }
ZL float __nv_rnormf(int n, const float *a) { return 1.0f / norm_scaled(n, a); }
