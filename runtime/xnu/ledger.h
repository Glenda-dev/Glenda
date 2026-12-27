// Included in the adapted ledger.c to inspect its private layout without
// duplicating the XNU struct definitions in the machine layer.
extern bool carrier_zone_contains(zone_id_t, uintptr_t);
#ifdef KHI_XNU_1_9
typedef int ledger_entry_id_t;
bool carrier_ledger_live(ledger_t ledger, ledger_entry_id_t key) {
  ledger_template_t t = &carrier_template;
  if (!t->lt_initialized || !t->lt_zone || t->lt_cnt != 1 ||
      !carrier_zone_contains(zone_index(t->lt_zone), (uintptr_t)ledger) ||
      ledger->l_template != t || os_ref_get_count(&ledger->l_refs) != 1 ||
      ledger->l_size != sizeof(struct ledger_entry) ||
      key != ledger_key_lookup(t, "cpu_time") ||
      key != ledger_entry_id(sizeof(struct ledger_entry), 0) ||
      !is_entry_valid_and_active(ledger, key))
    return false;
  struct ledger_entry *entry = (struct ledger_entry *)ledger->l_entries;
  return entry->le_limit == LEDGER_LIMIT_INFINITY && !entry->le_credit &&
         !entry->le_debit && !entry->_le.le_refill.le_refill_period;
}
#else
bool carrier_ledger_live(ledger_t ledger, ledger_entry_id_t key) {
  ledger_template_t t = &thread_ledger_template;
  if (!t->lt_zone || t->lt_cnt != 1 || t->lt_counters || t->lt_tabs ||
      t->lt_size != sizeof(struct ledger) + sizeof(struct ledger_entry) ||
      !carrier_zone_contains(zone_index(t->lt_zone), (uintptr_t)ledger) ||
      ledger->l_template != t || os_ref_get_count_raw(&ledger->l_refs) != 1 ||
      key != ledger_key_lookup(t, "cpu_time", true) ||
      (key & ENTRY_ID_OFFSET_MASK) != sizeof(struct ledger) ||
      !(key & LFEAT_REFILL) || !(key & LFEAT_DEBIT))
    return false;
  ledger_entry_t entry = le_get(ledger, key);
  return entry->le_limit == LEDGER_LIMIT_INFINITY &&
         !entry->le_credit && !entry->le_debit && !entry->le_refill_period;
}

#endif

bool carrier_ledger_drop(thread_t th, ledger_entry_id_t key) {
  ledger_t ledger = th->t_threadledger;
  if (!carrier_ledger_live(ledger, key))
    return false;
  uintptr_t addr = (uintptr_t)ledger;
  zone_id_t id = zone_index(ledger->l_template->lt_zone);
  ledger_reference(ledger);
#ifdef KHI_XNU_1_9
  if (os_ref_get_count(&ledger->l_refs) != 2)
#else
  if (os_ref_get_count_raw(&ledger->l_refs) != 2)
#endif
    return false;
  ledger_dereference(ledger);
  if (!carrier_ledger_live(ledger, key))
    return false;
  th->t_threadledger = LEDGER_NULL;
  ledger_dereference(ledger);
  return !carrier_zone_contains(id, addr);
}
