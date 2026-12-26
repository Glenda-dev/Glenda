package guest

// ExecLen excludes the NUL. BlobLen includes a NUL after every argument
// and environment string, in that order. All buffers must be disjoint.
type StackConfig struct {
	ExecName, Blob                              uintptr
	ExecLen, BlobLen, Argc, Envc                uint64
	UID, EUID, GID, EGID, Secure, HWCap, HWCap2 uint64
	Random                                      [16]byte
}

// Check ranges after PlanELF but before publishing either image.
func elfLayout(program, loader *ELF, guard uint64) int64 {
	if program == nil || program.Count == 0 || program.Count > 16 || (program.InterpLen == 0) != (loader == nil) {
		return -8
	}
	if loader != nil {
		if loader.Count == 0 || loader.Count > 16 || loader.InterpLen != 0 {
			return -80
		}
		if loader.MappedBytes > elfBudget || program.MappedBytes > elfBudget-loader.MappedBytes {
			return -12
		}
	}
	for i := uint64(0); i < program.Count; i++ {
		p := &program.Loads[i]
		if p.Vaddr+p.Memsz > guard {
			return -8
		}
		if loader == nil {
			continue
		}
		for j := uint64(0); j < loader.Count; j++ {
			l := &loader.Loads[j]
			if l.Vaddr+l.Memsz > guard || (p.Vaddr&^4095) < l.Vaddr+l.Memsz && (l.Vaddr&^4095) < p.Vaddr+p.Memsz {
				return -8
			}
		}
	}
	return 0
}

// BuildStack clears a page-sized multiple of scratch and returns the target
// SP or a negative errno. top is exclusive. Supply successful PlanELF results
// (nil loader for static executables). Start at loader.Entry when present.
func BuildStack(scratch uintptr, size, top uint64, program, loader *ELF, cfg *StackConfig) int64 {
	if cfg == nil || scratch == 0 || scratch&7 != 0 || size > ^uint64(0)-uint64(scratch) {
		return -14
	}
	if top > elfLimit || top%elfPage != 0 || size == 0 || size%elfPage != 0 || size > top || top-size < 2*elfPage {
		return -22
	}
	bottom := top - size
	if err := elfLayout(program, loader, bottom-elfPage); err != 0 {
		return err
	}
	if cfg.ExecName == 0 || cfg.Blob == 0 || cfg.ExecLen > ^uint64(0)-uint64(cfg.ExecName) || cfg.BlobLen > ^uint64(0)-uint64(cfg.Blob) {
		return -14
	}
	if cfg.Secure > 1 || cfg.Argc == 0 || cfg.ExecLen == 0 {
		return -22
	}
	if cfg.ExecLen >= 32*elfPage || cfg.Argc > size/8 || cfg.Envc > size/8 || cfg.BlobLen > size {
		return -7
	}
	// argc, two NULLs, 19 aux entries and AT_NULL.
	words := cfg.Argc + cfg.Envc + 3 + 40
	if words*8+cfg.BlobLen+cfg.ExecLen+1+16 > size {
		return -7
	}
	var entropy byte
	for i := 0; i < 16; i++ {
		entropy |= cfg.Random[i]
	}
	if entropy == 0 {
		return -22
	}
	b, name, blob := elfAt(scratch), elfAt(cfg.ExecName), elfAt(cfg.Blob)
	for i := uint64(0); i < size; i += 8 {
		b.word(i, 0)
	}
	for i := uint64(0); i < 16; i++ {
		b.put(size-16+i, cfg.Random[i])
	}
	cursor := size - 16 - cfg.ExecLen - 1
	execfn := bottom + cursor
	for i := uint64(0); i < cfg.ExecLen; i++ {
		c := name.get(i)
		if c == 0 {
			return -22
		}
		b.put(cursor+i, c)
	}
	// Linux places the argv strings in ascending address order followed
	// immediately by envp. Programs including login reuse this exact range
	// to set their process title. The vectors have separate NULL entries.
	cursor -= cfg.BlobLen
	sp := (cursor - words*8) &^ 15
	b.word(sp, cfg.Argc)
	pos := sp + 8
	var start uint64
	for i := uint64(0); i < cfg.Argc+cfg.Envc; i++ {
		end := start
		for end < cfg.BlobLen && blob.get(end) != 0 {
			end++
		}
		if end == cfg.BlobLen {
			return -22
		}
		if end-start >= 32*elfPage {
			return -7
		}
		for j := start; j < end; j++ {
			b.put(cursor+j, blob.get(j))
		}
		b.word(pos, bottom+cursor+start)
		pos += 8
		if i+1 == cfg.Argc {
			pos += 8
		}
		start = end + 1
	}
	if start != cfg.BlobLen {
		return -22
	}
	pos += 8
	var base uint64
	if loader != nil {
		base = loader.Base
	}
	aux := [...]uint64{
		3, program.PHDR, 4, 56, 5, program.PHNum, 6, elfPage, 7, base, 8, 0, 9, program.Entry,
		11, cfg.UID, 12, cfg.EUID, 13, cfg.GID, 14, cfg.EGID,
		16, cfg.HWCap, 17, 100, 23, cfg.Secure, 25, top - 16, 26, cfg.HWCap2, 31, execfn,
		27, 28, 28, 32, // AT_RSEQ_FEATURE_SIZE, AT_RSEQ_ALIGN
		0, 0,
	}
	for i := 0; i < len(aux); i++ {
		b.word(pos+uint64(i)*8, aux[i])
	}
	return int64(bottom + sp)
}
