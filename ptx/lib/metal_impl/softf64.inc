// Included inside extern "C" of zluda_ptx_metal_impl.cpp, after cvt.inc and float.inc.
//
// binary64 in software for the Metal path (Metal has no double): air_lower.cpp (softF64) rewrites every binary64
// operation of a kernel into these helpers and fop_64 (float.inc: add, sub, mul, fma, min, max), on the bit
// patterns. Each one is the IEEE operation, correctly rounded in the given mode, computed with the library's exact
// arithmetic (XF); results that are NaN are the canonical NaN, which PTX allows for binary64 arithmetic too.
// ctrl: bits 9-11 the rounding mode (RM_*), bits 4-7 a floating-point type (T_*), bits 0-4 an integer type.

    // div (op 0) and sqrt (op 1)
    uint64_t FUNC(sf64_divsqrt)(uint64_t a, uint64_t b, uint32_t ctrl)
    {
        int rm = (ctrl >> 9) & 7;
        XF x = xdec_t(a, T_F64, false), y = xdec_t(b, T_F64, false);
        XF v = (ctrl & 3) == 1 ? xf_sqrt(x, 53) : xf_div(x, y, 53);
        return xfin(v, T_F64, rm, 0, 0, 0, false);
    }
    // fcmp with LLVM's predicate numbering: bit 0 equal, 1 greater, 2 less, 3 unordered
    bool FUNC(sf64_cmp)(uint64_t a, uint64_t b, uint32_t pred)
    {
        if (bits_nan(a, T_F64) || bits_nan(b, T_F64))
            return (pred & 8) != 0;
        int c = xf_cmp(xdec_t(a, T_F64, false), xdec_t(b, T_F64, false));
        return (c == 0 && (pred & 1)) || (c > 0 && (pred & 2)) || (c < 0 && (pred & 4));
    }
    // to an integer (T_U8 .. T_S64), toward zero: out of range saturates (PTX's cvt), NaN gives 0 with bit 5 (LLVM's
    // fpto[su]i.sat) and PTX's value otherwise
    uint64_t FUNC(sf64_to_int)(uint64_t a, uint32_t ctrl)
    {
        if ((ctrl & 32) && bits_nan(a, T_F64))
            return 0;
        return xf2i(xdec_t(a, T_F64, false), RM_RZ, ctrl & 31, true);
    }
    // from an integer (T_U8 .. T_S64)
    uint64_t FUNC(sf64_from_int)(uint64_t v, uint32_t ctrl)
    {
        return xfin(xdec_int(v, ctrl & 31), T_F64, (ctrl >> 9) & 7, 0, 0, 0, false);
    }
    // to / from a narrower IEEE format (T_F32, T_F16, T_BF16)
    uint64_t FUNC(sf64_to_narrow)(uint64_t a, uint32_t ctrl)
    {
        return xfin(xdec_t(a, T_F64, false), (ctrl >> 4) & 15, (ctrl >> 9) & 7, 0, 0, 0, false);
    }
    uint64_t FUNC(sf64_from_narrow)(uint64_t a, uint32_t ctrl)
    {
        return xfin(xdec_t(a, (ctrl >> 4) & 15, false), T_F64, RM_RN, 0, 0, 0, false);
    }
    // round to an integral value in the given mode (floor, ceil, trunc, rint, round: RM_RNA); NaN quieted
    uint64_t FUNC(sf64_rndint)(uint64_t a, uint32_t ctrl)
    {
        if (bits_nan(a, T_F64))
            return a | (1ull << 51);
        return xfin(xf_rndint(xdec_t(a, T_F64, false), (ctrl >> 9) & 7), T_F64, RM_RN, 0, 0, 0, false);
    }
    // llvm.is.fpclass: the test mask's bits 0 sNaN, 1 qNaN, 2 -inf, 3 -normal, 4 -subnormal, 5 -zero, 6 +zero,
    // 7 +subnormal, 8 +normal, 9 +inf
    bool FUNC(sf64_class)(uint64_t a, uint32_t mask)
    {
        bool s = a >> 63;
        uint64_t e = (a >> 52) & 0x7FF, m = a & ((1ull << 52) - 1);
        int k;
        if (e == 0x7FF)
            k = m == 0 ? (s ? 2 : 9) : ((m >> 51) & 1) ? 1 : 0;
        else if (e == 0)
            k = m == 0 ? (s ? 5 : 6) : (s ? 4 : 7);
        else
            k = s ? 3 : 8;
        return (mask >> k) & 1;
    }
