/**
 * @file soft_fma.c
 * @brief Exact single-rounding IEEE-754 software `nx_fma` and `nx_fmaf` for `x86-64-v2` builds.
 *
 * Implements round-to-nearest-even fused multiply-add matching hardware FMA instructions across all
 * finite, infinite, and zero inputs (`tests/soft_fma_test.cpp`) without relying on host C runtime
 * `fma`/`fmaf` implementations (which suffer from double rounding in `compiler-rt` or tie-breaking
 * bugs in older `glibc` versions). NaN sign and payload bits may differ from `x86-64-v3` `vfnmadd*`
 * instructions when operands are negated before reaching `nx_fma` or when multiple NaNs interact.
 *
 * Compiled with `-ffp-contract=off` and hidden symbol visibility so calls resolve strictly inside
 * the player or game library into which this object is linked.
 */
#include <stdint.h>

typedef unsigned __int128 u128;

/** @brief Reinterpret an IEEE-754 `double` as its raw 64-bit bit pattern. */
static uint64_t bits(double d) {
    uint64_t u;
    __builtin_memcpy(&u, &d, 8);
    return u;
}

/** @brief Reinterpret a 64-bit IEEE-754 bit pattern as a `double`. */
static double from_bits(uint64_t u) {
    double d;
    __builtin_memcpy(&d, &u, 8);
    return d;
}

/**
 * @brief Compute exact single-rounded `float` fused multiply-add `(x * y) + z`.
 *
 * Evaluates the exact 48-bit product `a = (double)x * y` in `double` (53-bit significand) and adds
 * `b = (double)z`. Double rounding (`double -> float`) can only misround when `s = a + b` lands
 * exactly halfway between two `float` values (or within the subnormal range); in those rare cases,
 * Knuth's TwoSum recovers the exact residual `err` and nudges an even `s` by 1 ULP toward the true
 * sum (Boldo-Melquiond round-to-odd in `double`, where `53 > 2 * 24 + 2`).
 */
__attribute__((visibility("hidden"))) float nx_fmaf(float x, float y, float z) {
    const double a = (double)x * y, b = z, s = a + b;
    uint64_t u = bits(s);
    const uint64_t exp = u >> 52 & 0x7ff;
    if (__builtin_expect((u & 0x1fffffff) != 0x10000000 && exp >= 1023 - 126, 1) || exp == 0x7ff) return (float)s;
    const double t = s - a;
    const double err = (a - (s - t)) + (b - t);
    if (err != 0 && (u & 1) == 0) u += (bits(err) ^ u) >> 63 ? (uint64_t)-1 : 1;
    return (float)from_bits(u);
}

/**
 * @brief Right-shift 128-bit unsigned integer `x` by `n` bits while jamming lost non-zero bits into bit 0.
 *
 * Preserves the sticky bit required for exact IEEE-754 round-to-nearest-even tie breaking.
 */
static inline u128 shift_jam(u128 x, unsigned n) {
    if (n == 0) return x;
    if (n >= 128) return x != 0;
    return x >> n | ((x << (128 - n)) != 0);
}

/**
 * @brief Extract the normalized 53-bit integer significand and base-2 exponent `*e` of finite non-zero `u`.
 *
 * Normalizes subnormal `double` inputs via `__builtin_clzll` so the leading `1` always sits at bit 52.
 */
static inline uint64_t significand(uint64_t u, int* e) {
    const int be = (int)(u >> 52 & 0x7ff);
    const uint64_t m = u & 0xfffffffffffffull;
    if (be) return *e = be - 1075, m | 1ull << 52;
    const int n = __builtin_clzll(m) - 11;
    *e = -1074 - n;
    return m << n;
}

/**
 * @brief Compute exact single-rounded `double` fused multiply-add `(x * y) + z`.
 *
 * Multiplies the 53-bit significands into an exact 106-bit `u128` product aligned at bit 125
 * (leaving 2 headroom bits for carry), aligns `z` with sticky `shift_jam`, performs exact signed
 * addition/subtraction, normalizes to bit 63 (handling subnormal underflow and overflow to infinity),
 * and rounds the low 11 guard/round/sticky bits once to nearest-even.
 */
__attribute__((visibility("hidden"))) double nx_fma(double x, double y, double z) {
    const uint64_t ux = bits(x), uy = bits(y), uz = bits(z);
    const uint64_t inf = 0x7ffull << 52, abs = ~(1ull << 63);
    if ((ux & inf) == inf || (uy & inf) == inf || x == 0 || y == 0) return x * y + z;
    if ((uz & inf) == inf) return z + z; /* also when x * y overflows to the other infinity; a NaN is quieted */

    int ex, ey;
    u128 p = (u128)significand(ux, &ex) * significand(uy, &ey); /* its top bit at 104 or 105 */
    int e = ex + ey;
    const int up = (p >> 105) ? 20 : 21; /* to bit 125 */
    p <<= up, e -= up;
    uint64_t sign = (ux ^ uy) >> 63;

    u128 r = p;
    if (uz & abs) {
        int ez;
        u128 q = (u128)significand(uz, &ez) << 73; /* to bit 125 */
        ez -= 73;
        const uint64_t zsign = uz >> 63;
        if (e > ez || (e == ez && p >= q)) {
            q = shift_jam(q, (unsigned)(e - ez));
            r = sign == zsign ? p + q : p - q;
        } else {
            p = shift_jam(p, (unsigned)(ez - e));
            r = sign == zsign ? q + p : q - p;
            e = ez;
            sign = zsign;
        }
        if (r == 0) return 0.0; /* opposite and equal: +0 */
    }

    /* r * 2^e, its top bit moved to bit 63 */
    const uint64_t hi = (uint64_t)(r >> 64);
    const int top = hi ? 127 - __builtin_clzll(hi) : 63 - __builtin_clzll((uint64_t)r);
    uint64_t m = top > 63 ? (uint64_t)shift_jam(r, (unsigned)(top - 63)) : (uint64_t)r << (63 - top);
    const int et = e + top; /* the exponent of the top bit */
    sign <<= 63;
    if (et > 1023) return from_bits(sign | inf);
    uint64_t exp = 0;
    if (et >= -1022) exp = (uint64_t)(et + 1022) << 52; /* the top bit itself adds the last 1 */
    else m = (uint64_t)shift_jam(m, (unsigned)(-1022 - et));
    /* 11 bits below the significand, rounded to nearest, ties to even; a carry goes into the exponent, and on to the
     * infinity, as the encoding has it */
    const uint64_t low = m & 0x7ff;
    m >>= 11;
    m += low > 0x400 || (low == 0x400 && (m & 1));
    return from_bits(sign | (exp + m));
}
