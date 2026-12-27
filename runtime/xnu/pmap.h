// One logical address space per internal task. These page numbers are
// indices in the image's private pool. They never name host frames.
#include <arm/pmap/pmap_pt_geometry.h>
#include <geometry.inc>

enum {
  page_bytes = 4096,
#ifdef KHI_REMAP
  pages_per_task = 7,
#else
  pages_per_task = 6,
#endif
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
static thread_t page_owner[2];
static unsigned stack_leaf[2];
static uint64_t leaf_protection(void) {
  return ARM_PTE_TYPE_VALID | ARM_PTE_AP(AP_RWNA) | ARM_PTE_PNX | ARM_PTE_NX;
}
extern vm_map_t carrier_vm_map(pmap_t, vm_map_address_t, vm_map_address_t);
extern bool carrier_vm_writable(vm_map_t, vm_map_address_t);
extern void carrier_vm_drop(vm_map_t);
extern bool carrier_vm_drained(void);

vm_map_address_t phystokv(pmap_paddr_t pa) {
  if (pa % page_bytes || pa < page_bytes || pa > sizeof(pool))
    __builtin_trap();
  return (uintptr_t)pool[pa / page_bytes - 1];
}

static bool valid_leaf(unsigned owner, uint64_t va, uint64_t entry) {
  unsigned leaf = va < stack_va ? 4 : stack_leaf[owner];
  uint64_t expected = (owner * pages_per_task + leaf + 1) * page_bytes;
  return entry == (expected | leaf_protection());
}

static volatile uint64_t *resolve(thread_t th, uint64_t va) {
  if (!th->map || th->map != get_threadtask(th)->map || (va & 7) ||
      !carrier_vm_writable(th->map, va))
    return NULL;
  pmap_t p = th->map->pmap;
  unsigned owner = (p == &spaces[0]) ? 0 : 1;
  if (p != &spaces[owner] || th != page_owner[owner] ||
      p->tte != pool[owner * pages_per_task] || p->pmap_pt_attr != &geometry)
    return NULL;
  pt_entry_t *entry = pmap_pte(p, va);
  if (!entry || (*entry & ARM_PTE_TYPE_MASK) != ARM_PTE_TYPE_VALID)
    return NULL;
  uint64_t pa = *entry & ARM_TTE_TABLE_MASK;
  if (!valid_leaf(owner, va, *entry))
    return NULL;
  return (volatile uint64_t *)(phystokv(pa) + (va % page_bytes));
}

static int map_task(unsigned i, thread_t th) {
  if (i >= 2 || page_owner[i])
    return -1;
  page_owner[i] = th;
  stack_leaf[i] = 5;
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
    *entry = (first + 5 + n) * page_bytes | leaf_protection();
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

static bool retire_pages(thread_t th) {
  unsigned i = th == page_owner[0] ? 0 : 1;
  if (page_owner[i] != th || th->map->pmap != &spaces[i])
    return false;
  *pmap_pte(&spaces[i], tls_va) = 0;
  *pmap_pte(&spaces[i], stack_va) = 0;
  page_owner[i] = NULL;
  for (unsigned p = 0; p < pages_per_task; ++p) {
    volatile uint64_t *page = pool[i * pages_per_task + p];
    for (unsigned n = 0; n < 512; ++n)
      page[n] = 0;
  }
  return true;
}

#ifdef KHI_REMAP
extern bool carrier_remove_stack(vm_map_t, vm_map_address_t);
extern bool carrier_restore_stack(vm_map_t, vm_map_address_t);

// Only A, while actually suspended on its disk wait. The replacement is
// already wired and cannot overlap any stack or TLS page in B's pool.
static bool detach_stack(thread_t th) {
  if (th != page_owner[0] || current_thread() == th ||
      !(th->state & TH_WAIT) || th->state & TH_RUN ||
      th->suspend_count != 2 || stack_leaf[0] != 5 ||
      !resolve(th, stack_top - 16) || !carrier_remove_stack(th->map, stack_va))
    return false;
  pt_entry_t *pte = pmap_pte(&spaces[0], stack_va);
  if (!pte || resolve(th, stack_top - 16))
    return false;
  *pte = 0;
  for (unsigned i = 0; i < 512; ++i) {
    volatile uint64_t *old = pool[5];
    pool[6][i] = old[i];
    old[i] = 0;
  }
  return !resolve(th, stack_top - 16) && resolve(th, tls_va);
}

static bool reattach_stack(thread_t th, thread_t current) {
  if (th != page_owner[0] || current != page_owner[1] ||
      current_thread() != current || !(th->state & TH_WAIT) ||
      (th->state & TH_RUN) || th->suspend_count != 2 ||
      stack_leaf[0] != 5 || resolve(th, stack_top - 16) ||
      !resolve(current, stack_top - 16) || !resolve(current, tls_va))
    return false;
  pt_entry_t *pte = pmap_pte(&spaces[0], stack_va);
  if (!pte || *pte || !carrier_restore_stack(th->map, stack_va) ||
      resolve(th, stack_top - 16))
    return false;
  for (unsigned i = 0; i < 512; ++i)
    if (((volatile uint64_t *)pool[5])[i])
      return false;
  stack_leaf[0] = 6;
  const uint64_t leaf = 7 * page_bytes | leaf_protection();
  // A retired stack, a TLS alias, the other task's backing and a leaf
  // without execute-never are all outside this machine profile.
  uint64_t rejected[] = {6 * page_bytes | leaf_protection(),
                         5 * page_bytes | leaf_protection(),
                         (pages_per_task + 6) * page_bytes | leaf_protection(),
                         leaf & ~ARM_PTE_NX};
  for (unsigned i = 0; i < 4; i++) {
    if (valid_leaf(0, stack_top - 16, rejected[i]))
      return false;
  }
  *pte = leaf;
  volatile uint64_t *restored = resolve(th, stack_top - 16);
  return restored && *restored == thread_tid(th) &&
         !resolve(th, stack_va - 8) && !resolve(th, stack_top);
}
#endif
