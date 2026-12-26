package control

import (
	"crypto/sha256"
	"fmt"
	"testing"
)

// A single failure either leaves the previous generation or persists the
// new generation with a lost completion. Retry via a newly opened service.
func TestDecisionCuts(t *testing.T) {
	for _, point := range []string{"prepared", "seal", "commit", "accept", "external", "grant", "activate", "receipt"} {
		for _, persisted := range []bool{false, true} {
			t.Run(fmt.Sprintf("%s/stable=%t", point, persisted), func(t *testing.T) {
				ea, eb, ec := env{self: a}, env{self: b}, env{self: c}
				x := &testService{data: make([]byte, 24)}
				dev := new(device)
				session := Session{Volume: vol, Writer: a, Mount: root, MountGen: 7, Generation: 40}
				var src, dst *Owner
				var disk *Volume
				open := func() {
					var err error
					src, err = OpenOwner(ea.local(), root, a, 7, x)
					ok(t, err)
					dst, err = OpenOwner(eb.local(), root, a, 7, x)
					ok(t, err)
					disk, err = OpenVolume(ec.local(), session, dev)
					ok(t, err)
				}
				open()
				checkSingle := func() {
					if src.Serving(7) && dst.Serving(8) {
						t.Fatal("two serving owners")
					}
					current, err := disk.Current()
					ok(t, err)
					if current.Generation > 40 {
						if _, err := disk.Begin(session); err == nil {
							t.Fatal("stale write")
						}
					}
					if current.Generation == 42 && (current.Writer != b || current.MountGen != 8) {
						t.Fatal("wrong grant")
					}
				}
				cut := func(id string, at *env, f func() error) {
					if point == id {
						at.fail, at.after = true, persisted
						if err := f(); err != ErrDisk {
							t.Fatalf("unexpected completion %v", err)
						}
						at.fail = false
						open()
						checkSingle()
					}
					ok(t, f())
					checkSingle()
				}
				prepare := Request{Method: 20, Op: op, Object: root, Expected: 7, Transfer: Transfer{a, b, 8, "glenda.test.State@1.0.0", []Ref{vol}}}
				ok(t, src.Start(prepare))
				call(t, dst, a, prepare)
				block := Request{Method: 21, Op: op, Object: root, Expected: 7, Data: Token{1, 1}, Bytes: 24}
				call(t, dst, a, block)
				ok(t, src.Stop(op))
				final := Request{Method: 22, Op: op, Object: root, Expected: 7, Count: 1, Total: 24, Digest: sha256.Sum256(x.data)}
				cut("prepared", &eb, func() error { _, err := dst.Handle(a, final); return err })
				ok(t, src.TargetPrepared(b, final, call(t, dst, a, final)))
				seal := Request{Method: 30, Op: op, Object: vol, Expected: 40, Mount: root, MountGen: 7, Next: b}
				ticket, err := disk.Begin(session)
				ok(t, err)
				if call(t, disk, a, seal).Phase != Draining {
					t.Fatal("old write not drained")
				}
				ok(t, disk.Finish(ticket))
				cut("seal", &ec, func() error { _, err := disk.Handle(a, seal); return err })
				before, decisionCode, err := disk.Inspect(op)
				ok(t, err)
				if before.Phase != NoWriter || before.Generation != 41 || decisionCode != 0 {
					t.Fatal("uncommitted volume changed", before, decisionCode)
				}
				x.external = Draining
				var decision Request
				cut("commit", &ea, func() error { var err error; decision, err = src.Decide(op, Commit); return err })
				if _, err := src.Decide(op, Abort); err == nil {
					t.Fatal("changed decision")
				}
				cut("accept", &eb, func() error { _, err := dst.Handle(a, decision); return err })
				cut("external", &ec, func() error { _, err := disk.Handle(a, decision); return err })
				grant := Request{Method: 31, Op: op, Object: vol, Expected: 41, Mount: root, MountGen: 8}
				cut("grant", &ec, func() error { _, err := disk.Handle(b, grant); return err })
				x.external = Active
				cut("activate", &eb, func() error { _, err := dst.Activate(op); return err })
				x.external = Settled
				receipt := Request{Method: 24, Op: op, Object: root, Expected: 7, NewGen: 8, Digest: decision.Digest}
				cut("receipt", &ea, func() error { _, err := src.Handle(b, receipt); return err })
				q := Request{Method: 7, Object: root, Expected: 7, Op: op, Family: Ownership}
				if call(t, dst, a, q).Phase != Active || call(t, src, b, q).Phase != Settled {
					t.Fatal("lost receipt")
				}
				if call(t, disk, a, seal).Generation != 42 {
					t.Fatal("old seal regressed generation")
				}
				invalid := session
				invalid.Writer.Boot++
				if _, err = disk.Begin(invalid); err == nil {
					t.Fatal("new boot acquired old grant")
				}
				eb.self.Boot++
				open()
				if dst.Serving(8) {
					t.Fatal("new boot acquired old execution authority")
				}
				ec.self.Boot++
				open()
				old, err := disk.Current()
				ok(t, err)
				if old.Writer != b || old.Generation != 42 {
					t.Fatal("lost committed grant", old)
				}
				after, decisionCode, err := disk.Inspect(op)
				ok(t, err)
				if after.Peer != b || after.Phase != Active || after.Generation != 42 || decisionCode != Commit {
					t.Fatal("lost durable decision", after, decisionCode)
				}
				if _, err = disk.Handle(b, grant); err != nil {
					t.Fatal("cannot replay prior grant", err)
				}
				if _, err = disk.Begin(old); err != ErrDenied {
					t.Fatal("storage reboot restored a stale write channel", err)
				}
			})
		}
	}
}

func TestStorageBootFencesInitialWriter(t *testing.T) {
	e := env{self: c}
	s := Session{Volume: vol, Writer: a, Generation: 40, Mount: root, MountGen: 7}
	for _, reboot := range []bool{false, false, true} {
		if reboot {
			e.self.Boot++
		}
		disk, err := OpenVolume(e.local(), s, &device{})
		ok(t, err)
		prior, err := disk.Current()
		ok(t, err)
		if prior != s {
			t.Fatal("lost previous writer record", prior)
		}
		if _, _, err = disk.Inspect(op); err != ErrDenied {
			t.Fatal("invented seal operation", err)
		}
		ticket, err := disk.Begin(prior)
		if reboot {
			if err != ErrDenied || ticket != 0 {
				t.Fatal("previous storage boot retained authority", err)
			}
		} else {
			ok(t, err)
			ok(t, disk.Finish(ticket))
		}
	}
}
