"""Bound the 1.9 dynamic ledger template to one thread CPU-time entry."""


def adapt(src, span, once, body):
    src = once(src, "template = kalloc_type(struct ledger_template, Z_WAITOK | Z_ZERO | Z_NOFAIL);", """
    static struct entry_template cpu;
    static uint16_t offsets[1];
    template = &carrier_template;
    if (template->lt_refs) __builtin_trap();
    template->lt_entries = &cpu;
    template->lt_entries_lut = offsets;""")
    src = span(src, "\tlck_mtx_init(&template->lt_lock", "\treturn template;", "")
    src = span(src, "#define template_lock(template)", "\n\n", """
static struct ledger_template carrier_template;
extern void carrier_ledger_lock(void);
extern void carrier_ledger_unlock(void);
#define template_lock(template) carrier_ledger_lock()
#define template_unlock(template) carrier_ledger_unlock()""")
    src = span(src, "\t/* If the table is full", "\tet = &template->lt_entries[template->lt_cnt];",
               "\tif (template->lt_cnt || template != &carrier_template) __builtin_trap();\n")
    src = span(src, "\ttemplate->lt_zone = zone_create(template->lt_name, ledger_size,",
               "\ttemplate->lt_initialized = true;", """
    extern zone_t carrier_thread_ledger_zone(const char *, vm_size_t);
    if (template != &carrier_template || template->lt_cnt != 1 ||
        template->lt_next_offset != sizeof(struct ledger_entry)) __builtin_trap();
    template->lt_zone = carrier_thread_ledger_zone(template->lt_name, ledger_size);
""")
    old = body(src, "ledger_instantiate")
    new = span(old, "\tif (template->lt_zone)", "\tledger->l_template = template;", """
    if (template != &carrier_template || !template->lt_initialized ||
        template->lt_cnt != 1) __builtin_trap();
    ledger = (zalloc_id)(zone_index(template->lt_zone), Z_WAITOK_ZERO_NOFAIL);
""")
    new = span(new, "\t\t} else if (et->et_flags & LF_IS_COUNTER)", "\n\t}\n\ttemplate_unlock",
               "\t\t} else { __builtin_trap(); }")
    src = once(src, old, new)
    old = body(src, "ledger_dereference")
    # The carrier template retains its permanent bootstrap reference.
    new = span(old, "#if ATOMIC_COUNTER_USE_PERCPU", "\n\t}\n}", """
        template_lock(template);
        if (template != &carrier_template || template->lt_refs <= 1) __builtin_trap();
        template->lt_refs--;
        template_unlock(template);
        zfree_id(zone_index(template->lt_zone), ledger);""")
    return once(src, old, new)
