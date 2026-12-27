#include "khi.h"
#include <assert.h>
#include <string.h>

#define RAM 0x40000000ull
#define BASE 0x5fc00000ull
#define PAGE 4096ull
#define KIND(k,r) ((k) | ((uint64_t)(r) << 32))
static uint64_t h[52] = {
    0x13142484bull, 416ull | 1ull<<32 | 7ull<<48, 223, 15, 7, 3,
    183ull | 12ull<<16 | 64ull<<32, BASE, 62500000, 160ull | 192ull<<32,
    BASE+PAGE, BASE+2*PAGE, BASE+3*PAGE, BASE+4*PAGE, PAGE,
    BASE+5*PAGE, 64, 0, 0, 1, 0, 0, 64, 1,
    RAM, 131072, KIND(6,5), 1,
    RAM+131072, BASE-RAM-131072, KIND(1,3), 1,
    BASE, PAGE, KIND(2,1), 1,
    BASE+PAGE, 2*PAGE, KIND(3,3), 1,
    BASE+3*PAGE, PAGE, KIND(4,1), 1,
    BASE+4*PAGE, PAGE, KIND(3,3), 1,
    BASE+5*PAGE, PAGE, KIND(4,1), 1,
};
int main(void) {
    static uint8_t mapped[4096] __attribute__((aligned(4096)));
    uintptr_t bases[] = {RAM, (uintptr_t)mapped};
    for (unsigned k=0; k<2; ++k) {
        struct khi_context context;
        assert(!khi_open(&context,bases[k],h,sizeof h));
        assert(context.catalog==1 && context.offered==223);
        memset(&context,0x5a,sizeof context);
        unsigned char saved[sizeof context];
        memcpy(saved,&context,sizeof context);
        for (unsigned n=0; n<sizeof h; n++)
            assert(khi_open(&context,bases[k],h,n));
        uint64_t invalid[][2] = {
            {1,416ull|2ull<<32|7ull<<48}, {2,479}, {3,31}, {5,0},
            {6,h[6]|1ull<<56}, {10,BASE+2*PAGE}, {19,0}, {22,65},
            {27,0}, {28,RAM}, {35,0}, {36,BASE}, {50,KIND(4,3)}
        };
        for (unsigned i=0; i<sizeof invalid/sizeof *invalid; ++i) {
            uint64_t index=invalid[i][0], old=h[index];
            h[index]=invalid[i][1];
            assert(khi_open(&context,bases[k],h,sizeof h));
            assert(!memcmp(&context,saved,sizeof context));
            h[index]=old;
        }
    }
}
