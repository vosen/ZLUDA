/* An application's view of the libraries: this program is linked the way one built against CUDA is
 * (-l:libcuda.so.1 -l:libcublas.so.12 -l:libcublasLt.so.12 -l:libcufft.so.11 -l:libcurand.so.10
 * -l:libcusparse.so.12 -l:libcusolver.so.11 -l:libcudnn.so.9 -l:libnvidia-ml.so.1, links to libzluda_metal.so:
 * run.sh) and calls
 * each library through the dynamic linker. The prototypes are declared here from the libraries' public
 * documentation and the MIT-licensed CUDA.jl bindings (no NVIDIA headers). Checks: the driver context, memory and
 * library handles are one library's state (a buffer from cuMemAlloc is used by every library), and each result
 * against a reference computed here on the host. */
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef uint64_t dptr;
typedef void *handle;
int cuInit(unsigned);
int cuDeviceGet(int *, int);
int cuCtxCreate_v2(handle *, unsigned, int);
int cuCtxDestroy_v2(handle);
int cuMemAlloc_v2(dptr *, size_t);
int cuMemFree_v2(dptr);
int cuMemcpyHtoD_v2(dptr, const void *, size_t);
int cuMemcpyDtoH_v2(void *, dptr, size_t);

int cublasCreate_v2(handle *);
int cublasDestroy_v2(handle);
int cublasSgemm_v2(handle, int, int, int, int, int, const float *, dptr, int, dptr, int, const float *, dptr, int);
int cublasLtCreate(handle *);
int cublasLtDestroy(handle);
size_t cublasLtGetVersion(void);

int cufftPlan1d(int *, int, int, int);
int cufftExecC2C(int, dptr, dptr, int);
int cufftDestroy(int);

int curandCreateGenerator(handle *, int);
int curandSetPseudoRandomGeneratorSeed(handle, unsigned long long);
int curandGenerateUniform(handle, dptr, size_t);
int curandDestroyGenerator(handle);

int cusparseCreate(handle *);
int cusparseDestroy(handle);
int cusparseCreateCsr(handle *, int64_t, int64_t, int64_t, dptr, dptr, dptr, int, int, int, int);
int cusparseCreateDnVec(handle *, int64_t, dptr, int);
int cusparseDestroySpMat(handle);
int cusparseDestroyDnVec(handle);
int cusparseSpMV_bufferSize(handle, int, const void *, handle, handle, const void *, handle, int, int, size_t *);
int cusparseSpMV(handle, int, const void *, handle, handle, const void *, handle, int, int, dptr);

int cusolverDnCreate(handle *);
int cusolverDnDestroy(handle);
int cusolverDnSgetrf_bufferSize(handle, int, int, dptr, int, int *);
int cusolverDnSgetrf(handle, int, int, dptr, int, dptr, dptr, dptr);
int cusolverDnSgetrs(handle, int, int, int, dptr, int, dptr, dptr, int, dptr);

int cudnnCreate(handle *);
int cudnnDestroy(handle);
int cudnnCreateTensorDescriptor(handle *);
int cudnnSetTensor4dDescriptor(handle, int, int, int, int, int, int);
int cudnnCreateFilterDescriptor(handle *);
int cudnnSetFilter4dDescriptor(handle, int, int, int, int, int, int);
int cudnnCreateConvolutionDescriptor(handle *);
int cudnnSetConvolution2dDescriptor(handle, int, int, int, int, int, int, int, int);
int cudnnConvolutionForward(handle, const void *, handle, dptr, handle, dptr, handle, int, dptr, size_t, const void *,
                            handle, dptr);

int nvmlInit_v2(void);
int nvmlDeviceGetCount_v2(unsigned *);
int nvmlShutdown(void);

static int failures;
#define CHECK(call)                                                                                               \
    do {                                                                                                          \
        int r_ = (call);                                                                                          \
        if (r_ != 0) {                                                                                            \
            printf("FAIL %s:%d %s returned %d\n", __FILE__, __LINE__, #call, r_);                                \
            exit(1);                                                                                              \
        }                                                                                                         \
    } while (0)
static void expect(const char *what, double err, double tol) {
    printf("%s %-8s error %.3g\n", err <= tol ? "PASS" : "FAIL", what, err);
    if (!(err <= tol))
        failures++;
}
static dptr up(const void *p, size_t n) {
    dptr d;
    CHECK(cuMemAlloc_v2(&d, n));
    if (p)
        CHECK(cuMemcpyHtoD_v2(d, p, n));
    return d;
}
static float frand(void) { return (float)((double)rand() / RAND_MAX - 0.5); }

static void blas(void) {
    enum { M = 37, N = 29, K = 23 };
    float a[M * K], b[K * N], c[M * N], want[M * N], one = 1, zero = 0;
    for (int i = 0; i < M * K; i++) a[i] = frand();
    for (int i = 0; i < K * N; i++) b[i] = frand();
    handle h;
    CHECK(cublasCreate_v2(&h));
    dptr da = up(a, sizeof a), db = up(b, sizeof b), dc = up(NULL, sizeof c);
    CHECK(cublasSgemm_v2(h, 0, 0, M, N, K, &one, da, M, db, K, &zero, dc, M));
    CHECK(cuMemcpyDtoH_v2(c, dc, sizeof c));
    double e = 0;
    for (int j = 0; j < N; j++)
        for (int i = 0; i < M; i++) {
            double s = 0;
            for (int k = 0; k < K; k++) s += (double)a[i + k * M] * b[k + j * K];
            want[i + j * M] = (float)s;
            e = fmax(e, fabs(c[i + j * M] - s));
        }
    expect("sgemm", e, 1e-4);
    CHECK(cublasDestroy_v2(h));
    CHECK(cublasLtCreate(&h));
    expect("lt", cublasLtGetVersion() > 0 ? 0 : 1, 0);
    CHECK(cublasLtDestroy(h));
    cuMemFree_v2(da), cuMemFree_v2(db), cuMemFree_v2(dc);
}

static void fft(void) {
    enum { L = 96, B = 3 };
    float x[2 * L * B], y[2 * L * B];
    for (int i = 0; i < 2 * L * B; i++) x[i] = frand();
    int p;
    CHECK(cufftPlan1d(&p, L, 0x29, B));
    dptr dx = up(x, sizeof x), dy = up(NULL, sizeof y);
    CHECK(cufftExecC2C(p, dx, dy, -1));
    CHECK(cuMemcpyDtoH_v2(y, dy, sizeof y));
    double e = 0;
    for (int b = 0; b < B; b++)
        for (int k = 0; k < L; k++) {
            double re = 0, im = 0;
            for (int n = 0; n < L; n++) {
                double t = -2 * M_PI * (double)k * n / L, xr = x[2 * (b * L + n)], xi = x[2 * (b * L + n) + 1];
                re += xr * cos(t) - xi * sin(t);
                im += xr * sin(t) + xi * cos(t);
            }
            e = fmax(e, fmax(fabs(y[2 * (b * L + k)] - re), fabs(y[2 * (b * L + k) + 1] - im)));
        }
    expect("fft", e, 1e-4);
    CHECK(cufftDestroy(p));
    cuMemFree_v2(dx), cuMemFree_v2(dy);
}

static void rng(void) {
    enum { N = 4096 };
    static float u[N];
    handle g;
    CHECK(curandCreateGenerator(&g, 100));
    CHECK(curandSetPseudoRandomGeneratorSeed(g, 1234));
    dptr d = up(NULL, sizeof u);
    CHECK(curandGenerateUniform(g, d, N));
    CHECK(cuMemcpyDtoH_v2(u, d, sizeof u));
    double mean = 0, bad = 0;
    for (int i = 0; i < N; i++) {
        mean += u[i] / N;
        bad += !(u[i] > 0 && u[i] <= 1);
    }
    expect("curand", fabs(mean - 0.5) + bad, 0.03);
    CHECK(curandDestroyGenerator(g));
    cuMemFree_v2(d);
}

static void sparse(void) {
    /* tridiagonal 2 -1 */
    enum { N = 50, NNZ = 3 * N - 2 };
    int rp[N + 1], ci[NNZ], k = 0;
    float v[NNZ], x[N], y[N], one = 1, zero = 0;
    for (int i = 0; i < N; i++) {
        rp[i] = k;
        for (int j = i - 1; j <= i + 1; j++)
            if (j >= 0 && j < N) ci[k] = j, v[k++] = j == i ? 2.f : -1.f;
        x[i] = frand();
    }
    rp[N] = k;
    handle h, a, vx, vy;
    CHECK(cusparseCreate(&h));
    dptr drp = up(rp, sizeof rp), dci = up(ci, sizeof ci), dv = up(v, sizeof v), dx = up(x, sizeof x),
         dy = up(NULL, sizeof y);
    CHECK(cusparseCreateCsr(&a, N, N, NNZ, drp, dci, dv, 2, 2, 0, 0));
    CHECK(cusparseCreateDnVec(&vx, N, dx, 0));
    CHECK(cusparseCreateDnVec(&vy, N, dy, 0));
    size_t bytes;
    CHECK(cusparseSpMV_bufferSize(h, 0, &one, a, vx, &zero, vy, 0, 0, &bytes));
    dptr buf = up(NULL, bytes ? bytes : 16);
    CHECK(cusparseSpMV(h, 0, &one, a, vx, &zero, vy, 0, 0, buf));
    CHECK(cuMemcpyDtoH_v2(y, dy, sizeof y));
    double e = 0;
    for (int i = 0; i < N; i++)
        e = fmax(e, fabs(y[i] - (2 * x[i] - (i ? x[i - 1] : 0) - (i + 1 < N ? x[i + 1] : 0))));
    expect("spmv", e, 1e-5);
    cusparseDestroySpMat(a), cusparseDestroyDnVec(vx), cusparseDestroyDnVec(vy);
    CHECK(cusparseDestroy(h));
    cuMemFree_v2(drp), cuMemFree_v2(dci), cuMemFree_v2(dv), cuMemFree_v2(dx), cuMemFree_v2(dy), cuMemFree_v2(buf);
}

static void solver(void) {
    enum { N = 40 };
    float a[N * N], b[N], x[N];
    for (int i = 0; i < N * N; i++) a[i] = frand();
    for (int i = 0; i < N; i++) a[i + i * N] += 4, x[i] = frand();
    for (int i = 0; i < N; i++) {
        double s = 0;
        for (int j = 0; j < N; j++) s += (double)a[i + j * N] * x[j];
        b[i] = (float)s;
    }
    handle h;
    CHECK(cusolverDnCreate(&h));
    int lwork, info = -1;
    dptr da = up(a, sizeof a), db = up(b, sizeof b), ipiv = up(NULL, N * sizeof(int)), dinfo = up(NULL, sizeof(int));
    CHECK(cusolverDnSgetrf_bufferSize(h, N, N, da, N, &lwork));
    dptr work = up(NULL, (size_t)(lwork > 0 ? lwork : 1) * sizeof(float));
    CHECK(cusolverDnSgetrf(h, N, N, da, N, work, ipiv, dinfo));
    CHECK(cusolverDnSgetrs(h, 0, N, 1, da, N, ipiv, db, N, dinfo));
    CHECK(cuMemcpyDtoH_v2(b, db, sizeof b));
    CHECK(cuMemcpyDtoH_v2(&info, dinfo, sizeof info));
    double e = info ? 1 : 0;
    for (int i = 0; i < N; i++) e = fmax(e, fabs(b[i] - x[i]));
    expect("getrs", e, 1e-4);
    CHECK(cusolverDnDestroy(h));
    cuMemFree_v2(da), cuMemFree_v2(db), cuMemFree_v2(ipiv), cuMemFree_v2(dinfo), cuMemFree_v2(work);
}

static void dnn(void) {
    /* a 3x3 cross-correlation, padding 1, of a 1 x 2 x 6 x 5 image by 3 filters (cuDNN's float NCHW) */
    enum { C = 2, H = 6, W = 5, K = 3 };
    static float x[C * H * W], w[K * C * 9], y[K * H * W];
    for (int i = 0; i < C * H * W; i++) x[i] = frand();
    for (int i = 0; i < K * C * 9; i++) w[i] = frand();
    handle h, xd, yd, wd, cd;
    CHECK(cudnnCreate(&h));
    CHECK(cudnnCreateTensorDescriptor(&xd));
    CHECK(cudnnCreateTensorDescriptor(&yd));
    CHECK(cudnnSetTensor4dDescriptor(xd, 0, 0, 1, C, H, W));
    CHECK(cudnnSetTensor4dDescriptor(yd, 0, 0, 1, K, H, W));
    CHECK(cudnnCreateFilterDescriptor(&wd));
    CHECK(cudnnSetFilter4dDescriptor(wd, 0, 0, K, C, 3, 3));
    CHECK(cudnnCreateConvolutionDescriptor(&cd));
    CHECK(cudnnSetConvolution2dDescriptor(cd, 1, 1, 1, 1, 1, 1, 1, 0));
    dptr dx = up(x, sizeof x), dw = up(w, sizeof w), dy = up(NULL, sizeof y);
    float one = 1, zero = 0;
    CHECK(cudnnConvolutionForward(h, &one, xd, dx, wd, dw, cd, 0, 0, 0, &zero, yd, dy));
    CHECK(cuMemcpyDtoH_v2(y, dy, sizeof y));
    double e = 0;
    for (int k = 0; k < K; k++)
        for (int i = 0; i < H; i++)
            for (int j = 0; j < W; j++) {
                double s = 0;
                for (int c = 0; c < C; c++)
                    for (int r = 0; r < 3; r++)
                        for (int t = 0; t < 3; t++) {
                            int ii = i + r - 1, jj = j + t - 1;
                            if (ii >= 0 && ii < H && jj >= 0 && jj < W)
                                s += x[(c * H + ii) * W + jj] * w[((k * C + c) * 3 + r) * 3 + t];
                        }
                e = fmax(e, fabs(s - y[(k * H + i) * W + j]));
            }
    expect("cudnn", e, 1e-5);
    CHECK(cudnnDestroy(h));
    cuMemFree_v2(dx), cuMemFree_v2(dw), cuMemFree_v2(dy);
}

int main(void) {
    int dev;
    handle ctx;
    unsigned count = 0;
    srand(7);
    CHECK(cuInit(0));
    CHECK(cuDeviceGet(&dev, 0));
    CHECK(cuCtxCreate_v2(&ctx, 0, dev));
    CHECK(nvmlInit_v2());
    CHECK(nvmlDeviceGetCount_v2(&count));
    expect("nvml", count == 1 ? 0 : 1, 0);
    CHECK(nvmlShutdown());
    blas();
    fft();
    rng();
    sparse();
    solver();
    dnn();
    CHECK(cuCtxDestroy_v2(ctx));
    printf("---- %s\n", failures ? "FAILED" : "all passed");
    return failures != 0;
}
