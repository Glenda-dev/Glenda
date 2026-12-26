// Clang emits these long-double complex intrinsics when direct products
// produce NaNs. Use real operations only, avoiding a recursive intrinsic.
#include "complex_impl.h"

#if LDBL_MANT_DIG == 113
#define product __multc3
#elif LDBL_MANT_DIG == 64
#define product __mulxc3
#endif

#ifdef product
typedef long double real;
static real component(real x, int inf) {
  if (inf)
    return copysignl(isinf(x) ? 1.L : 0.L, x);
  return isnan(x) ? copysignl(0.L, x) : x;
}
hidden long double complex product(real a, real b, real c, real d) {
  real ac = a * c, bd = b * d, ad = a * d, bc = b * c;
  real x = ac - bd, y = ad + bc;
  if (isnan(x) && isnan(y)) {
    int left = isinf(a) || isinf(b), right = isinf(c) || isinf(d);
    if (left || right || isinf(ac) || isinf(bd) || isinf(ad) || isinf(bc)) {
      a = component(a, left);
      b = component(b, left);
      c = component(c, right);
      d = component(d, right);
      x = INFINITY * (a * c - b * d);
      y = INFINITY * (a * d + b * c);
    }
  }
  return CMPLXL(x, y);
}
#endif
