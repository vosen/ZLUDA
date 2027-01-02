; Function Attrs: denormal_fpenv(preservesign)
define amdgpu_kernel void @ld_cache_operators(ptr addrspace(4) byref(i64) %"49", ptr addrspace(4) byref(i64) %"50") #0 {
  %"51" = alloca i64, align 8, addrspace(5)
  %"52" = alloca i64, align 8, addrspace(5)
  %"53" = alloca i32, align 4, addrspace(5)
  %"54" = alloca i32, align 4, addrspace(5)
  %"55" = alloca i32, align 4, addrspace(5)
  br label %1

1:                                                ; preds = %0
  br label %"48"

"48":                                             ; preds = %1
  call void @llvm.amdgcn.s.dcache.inv()
  %2 = load i64, ptr addrspace(4) %"49", align 8
  store i64 %2, ptr addrspace(5) %"51", align 8
  %3 = load i64, ptr addrspace(4) %"50", align 8
  store i64 %3, ptr addrspace(5) %"52", align 8
  %4 = load i64, ptr addrspace(5) %"51", align 8
  %"70" = inttoptr i64 %4 to ptr addrspace(1)
  %5 = load i32, ptr addrspace(1) %"70", align 4
  store i32 %5, ptr addrspace(5) %"53", align 4
  %6 = load i64, ptr addrspace(5) %"51", align 8
  %"71" = inttoptr i64 %6 to ptr addrspace(1)
  %"41" = getelementptr inbounds i8, ptr addrspace(1) %"71", i64 4
  %7 = load volatile i32, ptr addrspace(1) %"41", align 4
  store i32 %7, ptr addrspace(5) %"54", align 4
  %8 = load i64, ptr addrspace(5) %"51", align 8
  %"72" = inttoptr i64 %8 to ptr
  %"43" = getelementptr inbounds i8, ptr %"72", i64 8
  %9 = load volatile i32, ptr %"43", align 4
  store i32 %9, ptr addrspace(5) %"55", align 4
  %10 = load i64, ptr addrspace(5) %"52", align 8
  %11 = load i32, ptr addrspace(5) %"53", align 4
  %"73" = inttoptr i64 %10 to ptr addrspace(1)
  store i32 %11, ptr addrspace(1) %"73", align 4
  %12 = load i64, ptr addrspace(5) %"52", align 8
  %"74" = inttoptr i64 %12 to ptr addrspace(1)
  %"45" = getelementptr inbounds i8, ptr addrspace(1) %"74", i64 4
  %13 = load i32, ptr addrspace(5) %"54", align 4
  store i32 %13, ptr addrspace(1) %"45", align 4
  %14 = load i64, ptr addrspace(5) %"52", align 8
  %"75" = inttoptr i64 %14 to ptr addrspace(1)
  %"47" = getelementptr inbounds i8, ptr addrspace(1) %"75", i64 8
  %15 = load i32, ptr addrspace(5) %"55", align 4
  store i32 %15, ptr addrspace(1) %"47", align 4
  ret void
}

; Function Attrs: nocallback nofree nosync nounwind willreturn
declare void @llvm.amdgcn.s.dcache.inv() #1

attributes #0 = { denormal_fpenv(preservesign) "amdgpu-ieee"="false" "amdgpu-unsafe-fp-atomics"="true" "no-trapping-math"="true" "target-features"="+wavefrontsize32,-wavefrontsize64,+cumode,+precise-memory" "uniform-work-group-size"="true" }
attributes #1 = { nocallback nofree nosync nounwind willreturn }
