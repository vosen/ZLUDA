// Exhaustive check for the fast-mode tanh.approx polynomial in cpp/air_lower.cpp (tanhF).
// The ops marked zluda.flush.ok may flush subnormal operands/results; for every float with
// |x| < 0.6 the result must be bit-identical to full IEEE evaluation. Coefficients must match tanhF.
// Build: clang++ -std=c++17 -O2 -mfma -ffp-contract=off -pthread tanh_flush.cpp && ./a.out
// Expected: checked 2117284660, differ 0
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <thread>
#include <vector>
#include <atomic>
static inline float fl(float x){uint32_t u;memcpy(&u,&x,4);if((u&0x7F800000u)==0)u&=0x80000000u;memcpy(&x,&u,4);return x;}
static inline uint32_t bits(float x){uint32_t u;memcpy(&u,&x,4);return u;}
// F: flush operands and result of the marked operations (AGX ALU); the last fma is IEEE either way.
template<bool F> static float small(float x){
  auto m=[](float a,float b){return F?fl(fl(a)*fl(b)):a*b;};
  auto f=[](float a,float b,float c){return F?fl(std::fmaf(fl(a),fl(b),fl(c))):std::fmaf(a,b,c);};
  float z=m(x,x), p=-0.006339305080473423f;
  for(float cf:{0.02116510644555092f,-0.05388752743601799f,0.1333303451538086f,-0.3333333134651184f}) p=f(p,z,cf);
  return std::fmaf(m(x,z),p,x);
}
int main(){
  std::atomic<uint64_t> bad{0},n{0};
  unsigned T=std::thread::hardware_concurrency(); std::vector<std::thread> th;
  for(unsigned t=0;t<T;t++) th.emplace_back([&,t]{
    uint64_t b=0,c=0;
    for(uint64_t u=t;u<0x100000000ull;u+=T){
      float x; uint32_t v=(uint32_t)u; memcpy(&x,&v,4);
      if(!(std::fabs(x)<0.6f)) continue;
      c++;
      if(bits(small<true>(x))!=bits(small<false>(x))){ if(b<5) printf("diff %08x\n",v); b++; }
    }
    bad+=b; n+=c;});
  for(auto&x:th) x.join();
  printf("checked %llu, differ %llu\n",(unsigned long long)n.load(),(unsigned long long)bad.load());
  return bad.load()!=0;
}
