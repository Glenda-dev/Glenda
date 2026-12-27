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
// KHS1 and its prelinked copy of KHB1 occupy disjoint parts of one
// read-only page in the live image. Modify only this private host fixture.
static void hosted_binding(void) {
    static uint64_t page[512] __attribute__((aligned(4096))) = {
        0x13153484bull, 256ull | 6ull<<32, 7, 3, 0, 416, 0x8000, PAGE,
        1, 101, 0x8800, 1,
        2, 102, 0x3000, 1,
        3, 103, 0x0400, 1,
        4, 104, 0x0400, 1,
        6, 106, 0x0400, 1,
        7, 0,   0x0001, 1,
    };
    page[4] = (uintptr_t)(page+128);
    memcpy(page+128,h,sizeof h);
    assert(!khi_binding(page,0x8000,sizeof h));
    for (unsigned n=0;n<sizeof h;++n)
        assert(khi_binding(page,0x8000,n));
    assert(khi_binding(page,0x9000,sizeof h));
    const uint64_t invalid[][2] = {
        {0,page[0] | (1ull<<48)}, {1,224ull | 6ull<<32},
        {1,1056ull | 31ull<<32}, {2,8}, {3,4}, {4,h[7]}, {5,408},
        {6,0x9000}, {7,8192}, {8,1ull | 1ull<<32}, {9,0}, {10,0x800},
        {15,0}, {16,4}, {20,5}, {24,7}, {28,8}, {29,107}, {30,0x400},
        {132,9}, {133,2},
    };
    for (unsigned i=0;i<sizeof invalid/sizeof *invalid;++i) {
        uint64_t index=invalid[i][0], old=page[index];
        page[index]=invalid[i][1];
        assert(khi_binding(page,0x8000,sizeof h));
        page[index]=old;
    }
    // Only provider roles can carry different service slot indices.
    page[1]=320ull | 8ull<<32;
    for (unsigned i=0;i<2;++i) {
        uint64_t *role=page+32+i*4;
        role[0]=5ull | ((uint64_t)i<<32);
        role[1]=108+i;
        role[2]=0x400;
        role[3]=1;
    }
    assert(!khi_binding(page,0x8000,sizeof h));
    page[36]=page[32];
    assert(khi_binding(page,0x8000,sizeof h));
}

int main(void) {
    hosted_binding();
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
