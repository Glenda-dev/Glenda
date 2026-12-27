// Bounded resident-memory machine layer for a single KHI carrier.
// All page numbers are relative to this image. No host VA or translation
// table is borrowed. Bootstrap only admits non-growing, wired zones.
#include <kern/zalloc_internal.h>
#include <kern/startup.h>
#include <vm/vm_map_internal.h>
#include <vm/vm_page_internal.h>
#include <vm/vm_init_xnu.h>
#include <vm/vm_kern.h>
#include <zone_size.inc>

#ifdef KHI_XNU_1_9
#include <vm/vm_pageout.h>
// The VM_PAGER_NOT_CONFIGURED case: no compressor, pager or swap.
struct vm_config vm_config;
void vm_config_init(void) { __builtin_memset(&vm_config, 0, sizeof(vm_config)); }
#endif

enum { reserved_pages = 27, zone_count = ZONE_ID__FIRST_DYNAMIC + 12 };
static uint8_t arena[reserved_pages][PAGE_SIZE]
    __attribute__((aligned(PAGE_SIZE)));
extern vm_page_t vm_pages;
static struct vm_page pages[reserved_pages];
static uintptr_t next, end;
uint64_t sane_size;
struct zone zone_array[MAX_ZONES];
uint16_t _zc_mag_size;
static zone_id_t dynamic;
#ifdef KHI_XNU_1_9
// The old map-holes zone reserves every descriptor in one 16 KiB page.
#define CARRIER_ZONE_SLOTS (PAGE_SIZE / sizeof(struct vm_map_links))
#else
#define CARRIER_ZONE_SLOTS 256
#endif
static struct {
  uintptr_t start;
  uint64_t allocated[(CARRIER_ZONE_SLOTS + 63) / 64];
} backing[zone_count];
vm_map_t kernel_map;

int ml_early_cpu_max_number(void) { return 0; }
unsigned zpercpu_count(void) { return 1; }

void vm_page_bootstrap(vm_offset_t *lo, vm_offset_t *hi) {
  if (next || vm_pages_count || !lo || !hi)
    __builtin_trap();
  sane_size = sizeof(arena);
  next = (uintptr_t)arena;
  end = next + sane_size;
  vm_pages = pages;
  vm_pages_end = pages + reserved_pages;
  vm_pages_count = reserved_pages;
#if XNU_VM_HAS_LINEAR_PAGES_ARRAY
  vm_pages_first_pnum = 1;
#endif
  for (unsigned i = 0; i < reserved_pages; ++i) {
    vm_page_init(&pages[i], i + 1);
    if (!pages[i].vmp_busy || !pages[i].vmp_canonical ||
        VM_PAGE_GET_PHYS_PAGE(&pages[i]) != i + 1)
      __builtin_trap();
  }
  kernel_startup_initialize_upto(STARTUP_SUB_PMAP_STEAL);
  *lo = next;
  *hi = end;
}

vm_offset_t zone_early_mem_init(vm_size_t size) {
  if (!next || (size & PAGE_MASK) || !size || size > end - next)
    __builtin_trap();
  vm_page_stolen_count += size >> PAGE_SHIFT;
  vm_page_wire_count_initial += size >> PAGE_SHIFT;
  next += size;
  return next - size;
}

void zone_bootstrap(void) {
  if (!next || !vm_page_stolen_count || dynamic)
    __builtin_trap();
  dynamic = ZONE_ID__FIRST_DYNAMIC;
  _zc_mag_size = 1;
}

zone_t zone_create_ext(const char *name, vm_size_t size,
                       zone_create_flags_t flags, zone_id_t id,
                       void (^setup)(zone_t)) {
  if (id == ZONE_ID_ANY)
    id = dynamic++;
  if (!name || !dynamic || !id || id >= zone_count || zone_array[id].z_self ||
      !size || size > PAGE_SIZE || (flags & ZC_PERCPU))
    __builtin_trap();
  zone_t z = &zone_array[id];
  z->z_self = z;
  z->z_name = name;
  z->z_elem_size = zone_elem_adjust_size(name, size, flags, NULL);
  if (setup)
    setup(z);
  return z;
}

zone_t zone_create(const char *name, vm_size_t size,
                   zone_create_flags_t flags) {
  return zone_create_ext(name, size, flags, ZONE_ID_ANY, NULL);
}

void zone_cram_early(zone_t z, vm_offset_t addr, vm_size_t size) {
  zone_id_t id = zone_index(z);
  if (id >= zone_count || !z->z_elem_size || backing[id].start ||
      addr < (uintptr_t)arena || addr > next || size > next - addr ||
      (addr & PAGE_MASK) || !size || (size & PAGE_MASK))
    __builtin_trap();
  for (unsigned i = 0; i < zone_count; ++i) {
    uintptr_t start = backing[i].start;
    if (start &&
        addr <
            start + zone_array[i].z_elems_avail * zone_array[i].z_elem_size &&
        start < addr + size)
      __builtin_trap();
  }
  backing[id].start = addr;
  unsigned count = size / z->z_elem_size;
  if (!count || count < z->z_elems_rsv || count > CARRIER_ZONE_SLOTS)
    __builtin_trap();
  z->z_elems_avail = z->z_elems_free = count;
}

void *(zalloc_id)(zone_id_t id, zalloc_flags_t flags) {
  if (!id || id >= zone_count || !backing[id].start)
    __builtin_trap();
  zone_t z = &zone_array[id];
  for (unsigned i = 0; i < z->z_elems_avail; ++i) {
    uint64_t bit = 1ull << (i % 64);
    uint64_t *slot = &backing[id].allocated[i / 64];
    if (!(*slot & bit)) {
      *slot |= bit;
      --z->z_elems_free;
      void *p = (void *)(backing[id].start + i * z->z_elem_size);
      __builtin_memset(p, 0, z->z_elem_size);
      return p;
    }
  }
  if (flags & Z_NOFAIL)
    __builtin_trap();
  return NULL;
}

void(zfree_id)(zone_id_t id, void *addr) {
  if (!id || id >= zone_count || !backing[id].start)
    __builtin_trap();
  zone_t z = &zone_array[id];
  uintptr_t offset = (uintptr_t)addr - backing[id].start;
  if (offset % z->z_elem_size || offset / z->z_elem_size >= z->z_elems_avail)
    __builtin_trap();
  unsigned i = offset / z->z_elem_size;
  uint64_t bit = 1ull << (i % 64);
  uint64_t *slot = &backing[id].allocated[i / 64];
  if (!(*slot & bit))
    __builtin_trap();
  __builtin_memset(addr, 0, z->z_elem_size);
  *slot &= ~bit;
  ++z->z_elems_free;
}

#ifdef KHI_XNU_1_9
// The 1.9 header embeds both the linked-list sentinel and the RB tree.
// Entries remain owned by this single carrier throughout removal/relink.
static void store_init(vm_map_t map, unsigned shift) {
  vm_map_store_init(&map->hdr);
  map->hdr.page_shift = shift;
}
static vm_map_entry_t store_lookup(vm_map_t map, vm_map_address_t address) {
  vm_map_entry_t e;
  return vm_map_store_lookup_entry(map, address, &e) ? e : NULL;
}
static void store_insert(vm_map_t map, vm_map_entry_t e) {
  vm_map_entry_t prev;
  if (vm_map_store_lookup_entry(map, e->vme_start, &prev) ||
      e->vme_end != e->vme_start + 4096 || e->vme_end > map->max_offset ||
      e->vme_start < map->min_offset || prev->vme_next != vm_map_to_entry(map))
    __builtin_trap();
  _vm_map_store_entry_link(&map->hdr, prev, e);
  map->size += 4096;
}
static void store_remove(vm_map_t map, vm_map_entry_t e) {
  if (store_lookup(map, e->vme_start) != e || map->size < 4096)
    __builtin_trap();
  _vm_map_store_entry_unlink(&map->hdr, e, true);
  map->size -= 4096;
}
#else
#define store_init vm_map_store_init
#define store_lookup(map, addr) vm_map_store_lookup_entry(map, addr, false)
#define store_insert vm_map_store_insert
#define store_remove(map, entry) vm_map_store_remove(map, entry, VMS_REMOVE_NONE)
#endif

void kmem_init(vm_offset_t lo, vm_offset_t hi) {
  if (lo != next || hi != end || hi <= lo || vm_page_stolen_count ||
      vm_page_wire_count_initial || kernel_map)
    __builtin_trap();
  kernel_map = zalloc_id(ZONE_ID_VM_MAP, Z_WAITOK_ZERO_NOFAIL);
  store_init(kernel_map, PAGE_SHIFT);
  kernel_map->min_offset = lo;
  kernel_map->max_offset = hi;
}

void zone_invalid_panic(zone_t z) { __builtin_trap(); }

// XNU's map store is authoritative for policy. The ARM64 pmap then resolves a
// page number within the task's approved physical pool.
vm_map_t carrier_vm_map(pmap_t pmap, vm_map_address_t tls,
                        vm_map_address_t stack) {
  if (stack != tls + 8192 || (tls & 4095) || !pmap)
    __builtin_trap();
  vm_map_t map = zalloc_id(ZONE_ID_VM_MAP, Z_WAITOK_ZERO_NOFAIL);
  store_init(map, 12);
  map->min_offset = tls;
  map->max_offset = stack + 4096;
  map->pmap = pmap;
  for (unsigned i = 0; i < 2; ++i) {
    vm_map_entry_t e = zalloc_id(ZONE_ID_VM_MAP_ENTRY, Z_WAITOK_ZERO_NOFAIL);
    e->vme_start = i ? stack : tls;
    e->vme_end = e->vme_start + 4096;
    e->protection = e->max_protection = VM_PROT_READ | VM_PROT_WRITE;
    if (store_lookup(map, e->vme_start))
      __builtin_trap();
    store_insert(map, e);
    if (store_lookup(map, e->vme_end - 1) != e)
      __builtin_trap();
  }
  if (map->size != 8192 || map->hdr.nentries != 2 ||
      store_lookup(map, tls + 4096))
    __builtin_trap();
  return map;
}

bool carrier_vm_writable(vm_map_t map, vm_map_address_t addr) {
  if (!map || addr < map->min_offset || addr >= map->max_offset)
    return false;
  vm_map_entry_t e = store_lookup(map, addr);
  return e && (e->protection & VM_PROT_WRITE) && addr >= e->vme_start &&
         addr <= e->vme_end - 8;
}

#ifdef KHI_REMAP
// The one stopped mapping remains owned by this carrier. No allocator
// callback or new mapping may consume the withdrawn entry until restore.
static vm_map_entry_t sleeping_stack;
static vm_map_t sleeping_owner;

bool carrier_remove_stack(vm_map_t map, vm_map_address_t va) {
  if (sleeping_stack || !map || map == kernel_map || map->hdr.nentries != 2 ||
      map->size != 8192 || va + 4096 != map->max_offset)
    return false;
  vm_map_entry_t entry = store_lookup(map, va);
  if (!entry || entry->vme_start != va || entry->vme_end != va + 4096)
    return false;
  store_remove(map, entry);
  sleeping_stack = entry;
  sleeping_owner = map;
  return map->size == 4096 && map->hdr.nentries == 1 &&
         !store_lookup(map, va);
}

bool carrier_restore_stack(vm_map_t map, vm_map_address_t va) {
  vm_map_entry_t entry = sleeping_stack;
  if (!entry || map != sleeping_owner || entry->vme_start != va ||
      entry->vme_end != va + 4096 || map->hdr.nentries != 1 ||
      store_lookup(map, va))
    return false;
  store_insert(map, entry);
  sleeping_stack = NULL;
  sleeping_owner = NULL;
  return map->size == 8192 && map->hdr.nentries == 2 &&
         store_lookup(map, va + 4095) == entry;
}
#endif

void carrier_vm_drop(vm_map_t map) {
  if (map == kernel_map || !map || map->hdr.nentries != 2)
    __builtin_trap();
  while (map->hdr.nentries) {
    vm_map_entry_t e = vm_map_first_entry(map);
    vm_map_address_t va = e->vme_start;
    store_remove(map, e);
    if (store_lookup(map, va))
      __builtin_trap();
    zfree_id(ZONE_ID_VM_MAP_ENTRY, e);
  }
  if (map->size)
    __builtin_trap();
#ifdef KHI_XNU_1_9
  if (map->hdr.links.next != vm_map_to_entry(map) ||
      VMH_PREV(&map->hdr) != vm_map_to_entry(map) ||
      !RB_EMPTY(&map->hdr.rb_head_store))
    __builtin_trap();
#else
  vm_map_store_destroy(map);
#endif
  zfree_id(ZONE_ID_VM_MAP, map);
}

bool carrier_vm_drained(void) {
  return zone_count_allocated(&zone_array[ZONE_ID_VM_MAP]) == 1 &&
         zone_count_allocated(&zone_array[ZONE_ID_VM_MAP_ENTRY]) == 0 &&
#ifdef KHI_XNU_1_9
         !kernel_map->hdr.nentries && RB_EMPTY(&kernel_map->hdr.rb_head_store);
#else
         zone_count_allocated(&zone_array[ZONE_ID_VM_MAP_NODES]) == 1;
#endif
}

// Permanently wired extension carved from the fixed kernel map. Bootstrap
// is serialized; no caller can observe a half-registered arena.
static void wire_zone(zone_t z, const char *name, vm_size_t elem,
                      unsigned required, zone_create_flags_t flags) {
  if (!kernel_map || !required || required > 256 || !elem || elem > PAGE_SIZE)
    __builtin_trap();
  vm_size_t size =
      zone_get_early_alloc_size(name, elem, flags, required);
  vm_offset_t start = zone_early_mem_init(size);
  zone_cram_early(z, start, size);
  if (zone_count_free(z) < required)
    __builtin_trap();
  VM_PAGE_MOVE_STOLEN(size >> PAGE_SHIFT);
  kernel_map->min_offset = next;
}

zone_id_t carrier_zone_reserve(const char *name, vm_size_t elem,
                               unsigned required, zone_id_t id) {
  zone_t z = zone_create_ext(name, elem, ZC_ZFREE_CLEARMEM, id, NULL);
  wire_zone(z, name, elem, required, ZC_ZFREE_CLEARMEM);
  return zone_index(z);
}

bool carrier_zone_contains(zone_id_t id, uintptr_t addr) {
  if (!id || id >= zone_count || !backing[id].start)
    return false;
  zone_t z = &zone_array[id];
  uintptr_t off = addr - backing[id].start;
  if (off % z->z_elem_size || off / z->z_elem_size >= z->z_elems_avail)
    return false;
  unsigned index = off / z->z_elem_size;
  return (backing[id].allocated[index / 64] >> (index % 64)) & 1;
}

vm_size_t mem_size = sizeof(arena);
uint64_t max_mem_actual = sizeof(arena);

// Three private thread ledgers share an early, bounded zone. No CPU limit
// service, per-CPU tabs or dynamic expansion is available in this port.
zone_t carrier_thread_ledger_zone(const char *name, vm_size_t size) {
  return &zone_array[carrier_zone_reserve(name, size, 3, ZONE_ID_ANY)];
}

// task_zone_init computes its native stride and creates the real zone.
// A zero-byte prefix means no BSD process record exists in this port.
size_t proc_struct_size, proc_and_task_size;
const size_t proc_alignment = _Alignof(struct task);
zone_t proc_task_zone;

void carrier_task_require(task_t task) {
  if (!task || !carrier_zone_contains(ZONE_ID_PROC_TASK, (uintptr_t)task))
    __builtin_trap();
}

task_t carrier_task_alloc(unsigned existing) {
  if (!proc_task_zone || zone_index(proc_task_zone) != ZONE_ID_PROC_TASK ||
      proc_struct_size || proc_and_task_size != sizeof(struct task) || existing > 2)
    __builtin_trap();
  if (!existing)
    wire_zone(proc_task_zone, "proc_task", proc_and_task_size, 3,
              ZC_ZFREE_CLEARMEM | ZC_SEQUESTER);
  if (zone_count_allocated(proc_task_zone) != existing)
    __builtin_trap();
  task_t task = (zalloc_id)(ZONE_ID_PROC_TASK, Z_WAITOK_ZERO_NOFAIL);
  carrier_task_require(task);
  if (zone_count_allocated(proc_task_zone) != existing + 1)
    __builtin_trap();
  return task;
}

void carrier_task_drop(task_t task, unsigned remaining) {
  carrier_task_require(task);
  if (task == kernel_task || task->active || task->thread_count ||
      os_ref_get_count(&task->ref_count) || !remaining || remaining > 2)
    __builtin_trap();
  uintptr_t addr = (uintptr_t)task;
  zfree_id(ZONE_ID_PROC_TASK, task);
  if (zone_count_allocated(proc_task_zone) != remaining ||
      carrier_zone_contains(ZONE_ID_PROC_TASK, addr))
    __builtin_trap();
  carrier_task_require(kernel_task);
}

void carrier_thread_zone_wire(zone_t zone, vm_size_t size) {
  if (!zone || size != sizeof(struct thread) || zone_index(zone) != ZONE_ID_THREAD)
    __builtin_trap();
  wire_zone(zone, "threads", size, 3, ZC_SEQUESTER | ZC_ZFREE_CLEARMEM);
}

thread_t carrier_thread_alloc(zone_t zone, unsigned existing) {
  if (!zone || zone_index(zone) != ZONE_ID_THREAD || existing > 2 ||
      zone_count_allocated(zone) != existing)
    __builtin_trap();
  thread_t thread = (zalloc_id)(ZONE_ID_THREAD, Z_WAITOK_ZERO_NOFAIL);
  if (!carrier_zone_contains(ZONE_ID_THREAD, (uintptr_t)thread) ||
      zone_count_allocated(zone) != existing + 1)
    __builtin_trap();
  return thread;
}

void carrier_thread_drop(thread_t thread, unsigned remaining) {
  zone_t z = &zone_array[ZONE_ID_THREAD];
  uintptr_t addr = (uintptr_t)thread;
  if (!carrier_zone_contains(ZONE_ID_THREAD, addr) || remaining > 2 ||
      thread->active || thread->t_tro || thread->map || thread->t_threadledger)
    __builtin_trap();
  zfree_id(ZONE_ID_THREAD, thread);
  if (zone_count_allocated(z) != remaining || carrier_zone_contains(ZONE_ID_THREAD, addr))
    __builtin_trap();
}
