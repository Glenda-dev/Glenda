// One logical address space per internal task. These page numbers are
// indices in the image's private pool. They never name host frames.
#include <arm/pmap/pmap_pt_geometry.h>
#include <geometry.inc>

enum {
  page_bytes = 4096,
  pages_per_task = 6,
  tls_va = 0x401000,
  stack_va = 0x403000,
  stack_top = stack_va + page_bytes
};
static const pt_attr_t geometry = {.pta_level_info = pmap_table_level_info_4k,
                                   .pta_root_level = 0,
                                   .pta_max_level = PMAP_TT_L3_LEVEL,
                                   .pta_page_size = page_bytes,
                                   .pta_page_shift = 12,
                                   .pta_va_valid_mask =
                                       ARM_PTE_T0_REGION_MASK(TCR_EL1_4KB)};
static uint64_t pool[2 * pages_per_task][512] __attribute__((aligned(4096)));
static struct pmap spaces[2];
extern vm_map_t carrier_vm_map(pmap_t, vm_map_address_t, vm_map_address_t);
extern bool carrier_vm_writable(vm_map_t, vm_map_address_t);
extern void carrier_vm_drop(vm_map_t);
extern bool carrier_vm_drained(void);

vm_map_address_t phystokv(pmap_paddr_t pa) {
  if (pa % page_bytes || pa < page_bytes || pa > sizeof(pool))
    __builtin_trap();
  return (uintptr_t)pool[pa / page_bytes - 1];
}

static volatile uint64_t *resolve(thread_t th, uint64_t va) {
  if (!th->map || th->map != get_threadtask(th)->map || (va & 7) ||
      !carrier_vm_writable(th->map, va))
    return NULL;
  pmap_t p = th->map->pmap;
  pt_entry_t *entry = pmap_pte(p, va);
  if (!entry || (*entry & ARM_PTE_TYPE_MASK) != ARM_PTE_TYPE_VALID)
    return NULL;
  uint64_t pa = *entry & ARM_TTE_TABLE_MASK;
  uint64_t base = (p == &spaces[0] ? 1 : pages_per_task + 1) * page_bytes;
  if (pa < base + 4 * page_bytes || pa >= base + pages_per_task * page_bytes)
    return NULL;
  return (volatile uint64_t *)(phystokv(pa) + (va % page_bytes));
}

static int map_task(unsigned i, thread_t th) {
  pmap_t p = &spaces[i];
  unsigned first = i * pages_per_task;
  p->pmap_pt_attr = &geometry;
  p->tte = pool[first];
  p->min = tls_va;
  p->max = stack_top;
  th->map = get_threadtask(th)->map;
  if (!th->map || th->map->pmap != p)
    return -1;
  for (unsigned n = 0; n < 3; n++) {
    unsigned index = ttn_index(&geometry, tls_va, n);
    pool[first + n][index] = (first + n + 2) * page_bytes | ARM_TTE_BOOT_TABLE;
  }
  for (unsigned n = 0; n < 2; n++) {
    pt_entry_t *entry = pmap_pte(p, n ? stack_va : tls_va);
    if (!entry || *entry)
      return -1;
    *entry = (first + 5 + n) * page_bytes | ARM_PTE_TYPE_VALID |
             ARM_PTE_AP(AP_RWNA) | ARM_PTE_PNX | ARM_PTE_NX;
  }
  if (machine_thread_set_tsd_base(th, tls_va) != KERN_SUCCESS)
    return -1;
  if (!resolve(th, tls_va) || !resolve(th, stack_top - 16) ||
      resolve(th, stack_va - 8) || resolve(th, stack_top))
    return -1;
  *resolve(th, tls_va) = get_threadtask(th)->task_uniqueid;
  *resolve(th, stack_top - 16) = thread_tid(th);
  return 0;
}
