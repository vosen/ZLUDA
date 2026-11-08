; Function Attrs: denormal_fpenv(float: preservesign)
define amdgpu_kernel void @cvt_f64_f32(ptr addrspace(4) byref(i64) %"40", ptr addrspace(4) byref(i64) %"41") #0 {
  %"42" = alloca i64, align 8, addrspace(5)
  %"43" = alloca i64, align 8, addrspace(5)
  %"44" = alloca float, align 4, addrspace(5)
  %"45" = alloca double, align 8, addrspace(5)
  br label %1

1:                                                ; preds = %0
  br label %"39"

"39":                                             ; preds = %1
; Windows-only:   call void @llvm.amdgcn.s.dcache.inv()
  %2 = load i64, ptr addrspace(4) %"40", align 8
  store i64 %2, ptr addrspace(5) %"42", align 8
  %3 = load i64, ptr addrspace(4) %"41", align 8
  store i64 %3, ptr addrspace(5) %"43", align 8
  %4 = load i64, ptr addrspace(5) %"42", align 8
  %"54" = inttoptr i64 %4 to ptr addrspace(1)
  %5 = load float, ptr addrspace(1) %"54", align 4
  store float %5, ptr addrspace(5) %"44", align 4
  %6 = load float, ptr addrspace(5) %"44", align 4
  %"50" = fpext float %6 to double
  store double %"50", ptr addrspace(5) %"45", align 8
  %7 = load i64, ptr addrspace(5) %"43", align 8
  %8 = load double, ptr addrspace(5) %"45", align 8
  %"55" = inttoptr i64 %7 to ptr
  store double %8, ptr %"55", align 8
  ret void
}

; Windows-only: ; Function Attrs: nocallback nofree nosync nounwind willreturn
; Windows-only: declare void @llvm.amdgcn.s.dcache.inv() #1
; Windows-only:
attributes #0 = { denormal_fpenv(float: preservesign) "amdgpu-ieee"="false" "amdgpu-unsafe-fp-atomics"="true" "no-trapping-math"="true" "target-features"="+wavefrontsize32,-wavefrontsize64,+cumode,+precise-memory" "uniform-work-group-size"="true" }
; Windows-only: attributes #1 = { nocallback nofree nosync nounwind willreturn }
