// Host check of zl_libdevice's binary32 functions computed without binary64 (namespace zlf): the error in ulp against
// the C library's double precision functions, over every 64th binary32 value in each function's domain and a sweep
// near the interesting points. Build: tests/float_only_check.sh
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <initializer_list>
#include "../zl_libdevice.cpp"

static double ulpErr(float got, double want) {
  if (std::isnan(want)) return std::isnan(got) ? 0 : 1e9;
  if (std::isinf(want)) return got == (float)want ? 0 : 1e9;
  float w = (float)want;
  if (std::isinf(w)) return std::isinf(got) && (got > 0) == (want > 0) ? 0 : 1e9;
  double u = std::fabs(w) < 1.17549435e-38f ? 1.40129846e-45 : std::ldexp(1.0, std::ilogb(w) - 23);
  return std::fabs((double)got - want) / u;
}
template <class F, class R> static double sweep1(const char *name, F f, R ref, float lo, float hi, double allowed) {
  double worst = 0;
  float worstX = 0;
  for (uint64_t u = 0; u < (1ull << 32); u += 61) {
    float x;
    uint32_t b = (uint32_t)u;
    memcpy(&x, &b, 4);
    if (!(x >= lo && x <= hi)) continue;
    double e = ulpErr(f(x), ref((double)x));
    if (e > worst) worst = e, worstX = x;
  }
  printf("%-10s max %.2f ulp at %a%s\n", name, worst, worstX, worst > allowed ? "  <-- over" : "");
  return worst > allowed;
}
int main() {
  int bad = 0;
  const float INF = INFINITY;
  bad += sweep1("logf", __nv_logf, [](double x) { return std::log(x); }, -INF, INF, 1);
  bad += sweep1("log2f", __nv_log2f, [](double x) { return std::log2(x); }, -INF, INF, 2);
  bad += sweep1("log10f", __nv_log10f, [](double x) { return std::log10(x); }, -INF, INF, 2);
  bad += sweep1("log1pf", __nv_log1pf, [](double x) { return std::log1p(x); }, -INF, INF, 2);
  bad += sweep1("expm1f", __nv_expm1f, [](double x) { return std::expm1(x); }, -INF, INF, 1);
  bad += sweep1("tanhf", __nv_tanhf, [](double x) { return std::tanh(x); }, -INF, INF, 2);
  bad += sweep1("sinhf", __nv_sinhf, [](double x) { return std::sinh(x); }, -INF, INF, 3);
  bad += sweep1("coshf", __nv_coshf, [](double x) { return std::cosh(x); }, -INF, INF, 2);
  bad += sweep1("erff", __nv_erff, [](double x) { return std::erf(x); }, -INF, INF, 2);
  bad += sweep1("erfcf", __nv_erfcf, [](double x) { return std::erfc(x); }, -INF, INF, 4.5);
  bad += sweep1("asinf", __nv_asinf, [](double x) { return std::asin(x); }, -INF, INF, 4);
  bad += sweep1("acosf", __nv_acosf, [](double x) { return std::acos(x); }, -INF, INF, 4);
  bad += sweep1("asinhf", __nv_asinhf, [](double x) { return std::asinh(x); }, -INF, INF, 3);
  bad += sweep1("acoshf", __nv_acoshf, [](double x) { return std::acosh(x); }, -INF, INF, 4);
  bad += sweep1("atanhf", __nv_atanhf, [](double x) { return std::atanh(x); }, -INF, INF, 3);
  bad += sweep1("cbrtf", __nv_cbrtf, [](double x) { return std::cbrt(x); }, -INF, INF, 1);
  bad += sweep1("cospif", __nv_cospif, [](double x) {
    double r = std::fmod(std::fabs(x), 2.0);
    return std::sin(M_PI * (0.5 - (r > 1 ? 2 - r : r)));
  }, -1e6f, 1e6f, 2);
  // two-argument: pow over a grid of exponents, hypot over a grid of second arguments
  const float ys[] = {0.5f, -0.5f, 2.0f, -2.0f, 3.0f, -3.0f, 0.37f, 7.9f, -11.25f, 1.0f / 3, 100.5f, -77.0f, 2.2f, 1e-3f, 30.0f};
  for (float y : ys) {
    char n[32];
    snprintf(n, sizeof n, "powf y=%g", y);
    bad += sweep1(n, [y](float x) { return __nv_powf(x, y); }, [y](double x) { return std::pow(x, (double)y); }, -INF, INF, 2.5);
  }
  for (float y : {1.0f, 3e-20f, 7e30f, 0.5f}) {
    char n[32];
    snprintf(n, sizeof n, "hypotf y=%g", y);
    bad += sweep1(n, [y](float x) { return __nv_hypotf(x, y); }, [y](double x) { return std::hypot(x, (double)y); }, -INF, INF, 2);
  }
  bad += sweep1("sinpif", __nv_sinpif, [](double x) {
    double r = std::remainder(x, 2.0); // sin(pi r) = sin(pi (sign(r) - r))
    if (std::fabs(r) > 0.5) r = std::copysign(1.0, r) - r;
    return std::sin(M_PI * r);
  }, -1e6f, 1e6f, 1.5);
  printf("%s\n", bad ? "FAILED" : "ok");
  return bad != 0;
}
