package linux

import (
	"context"
	"errors"
	"testing"
)

type session struct {
	calls, events int
	allowed       bool
	cap           string
	q             Request
	value         uint64
	errno         uint32
	err           error
}

func (s *session) HasRootCapability(name string) bool { s.cap = name; return s.allowed }
func (s *session) Missing(uint64, string)             { s.events++ }
func (s *session) Invoke(_ context.Context, q Request) (uint64, uint32, error) {
	s.calls++
	s.q = q
	return s.value, s.errno, s.err
}

func TestMatrix(t *testing.T) {
	for _, machine := range []Machine{AMD64, ARM64, RV64} {
		table, err := NewTable(machine)
		if err != nil {
			t.Fatal(err)
		}
		full, partial, capability, fixed, event, implemented := 0, 0, 0, 0, 0, 0
		for nr := uint64(0); nr <= 471; nr++ {
			r, ok := table.Lookup(nr)
			expected := nr <= 243 && (nr != 38 || machine == ARM64) || machine == RV64 && (nr == 258 || nr == 259) || nr >= 260 && nr <= 294 || nr >= 424 && nr <= 469
			if machine == AMD64 {
				expected = nr <= 336 || nr >= 424 && nr <= 469
			}
			if ok != expected {
				t.Fatalf("%d/%d %+v", machine, nr, r)
			}
			s := new(session)
			got, err := table.dispatch(t.Context(), Call{Number: nr}, s)
			if err != nil && !errors.Is(err, ErrProtocol) {
				t.Fatal(err)
			}
			switch r.Policy {
			case "F", "P":
				if r.Policy == "F" {
					full++
				} else {
					partial++
				}
				if s.calls > 0 {
					implemented++
				} else if s.events != 1 || got != -38 {
					t.Fatal(nr)
				}
				continue
			case "E/EPERM", "E/ENOSYS", "E/EACCES", "E/EOPNOTSUPP":
				fixed++
				if got != map[string]int64{"E/EPERM": -1, "E/ENOSYS": -38, "E/EACCES": -13, "E/EOPNOTSUPP": -95}[r.Policy] || s.events != 0 {
					t.Fatal(nr)
				}
			case "E+EPERM", "E+ENODEV", "E+ENOSYS":
				event++
				if got != map[string]int64{"E+EPERM": -1, "E+ENODEV": -19, "E+ENOSYS": -38}[r.Policy] || s.events != 1 {
					t.Fatal(nr)
				}
			case "", "architecture", "unresolved":
				if s.events != 1 || got != -38 {
					t.Fatal(nr)
				}
			default:
				capability++
				if got != -1 || s.events != 0 || "C/"+s.cap != r.Policy {
					t.Fatal(nr)
				}
				s.allowed = true
				if v, e := table.dispatch(t.Context(), Call{Number: nr}, s); v != -38 || e != nil || s.events != 1 {
					t.Fatal(nr)
				}
			}
			if s.calls != 0 {
				t.Fatal(nr)
			}
		}
		if machine == AMD64 {
			if full != 228 || partial != 68 || fixed != 17 || event != 48 || capability != 22 {
				t.Fatal("AMD64 policy counts", full, partial, fixed, event, capability)
			}
		} else if full != 193 && machine == ARM64 || full+partial+fixed+capability+event != len(table.entries) && machine == ARM64 || fixed != 5 || capability != 18 {
			t.Fatal("policy counts")
		}
		t.Logf("%d F=%d P=%d E=%d E+=%d C=%d adapters=%d", machine, full, partial, fixed, event, capability, implemented)
	}
}

func TestTrapCompletion(t *testing.T) {
	for _, m := range []Machine{ARM64, RV64} {
		table, err := NewTable(m)
		if err != nil {
			t.Fatal(err)
		}
		for _, tc := range []struct {
			nr     uint64
			method string
			value  uint64
			errno  uint32
			want   int64
		}{
			{172, "P1", 7, 0, 7}, {63, "F1", 3, 0, 3}, {64, "F2", 0, 9, -9}, {174, "P11", 0, 0, 0},
		} {
			var reg Registers
			offset, index := 0, 8
			if m == RV64 {
				offset, index = 10, 17
			}
			reg[index] = tc.nr
			reg[offset], reg[offset+1], reg[offset+2] = 0xffffffff, 0x9000, 16
			s := &session{value: tc.value, errno: tc.errno}
			var p Pending
			for range 2 {
				got, err := p.Complete(t.Context(), table, table.Decode(reg), s)
				if got != tc.want || err != nil || s.calls != 1 || s.q.Method != tc.method {
					t.Fatal(tc, got, err, s)
				}
			}
			if tc.nr == 63 && s.q.Words != [6]uint64{^uint64(0), 0x9000, 16} {
				t.Fatal(s.q)
			}
		}
	}
}

func TestRefuseReplayAndBadResults(t *testing.T) {
	table, err := NewTable(ARM64)
	if err != nil {
		t.Fatal(err)
	}
	lost := errors.New("reply lost")
	for _, s := range []*session{{err: lost}, {errno: 512}, {value: 17}} {
		var p Pending
		for range 2 {
			_, err := p.Complete(t.Context(), table, Call{Number: 64, Args: [6]uint64{1, 0x1000, 16}}, s)
			if err == nil || s.err != nil && err != lost || s.calls != 1 {
				t.Fatal(s, err)
			}
		}
	}
	for _, tc := range []struct {
		nr, prot, offset uint64
		want             int64
	}{
		{222, 6, 0, -13}, {226, 7, 0, -13}, {222, 3, 1, -22}, {65, 1025, 0, -22}, {1 << 63, 0, 0, -38},
	} {
		s := new(session)
		got, err := table.dispatch(t.Context(), Call{Number: tc.nr, Args: [6]uint64{0, 4096, tc.prot, 0, 0, tc.offset}}, s)
		if got != tc.want || err != nil || s.calls != 0 {
			t.Fatal(tc, got, err)
		}
	}
}

func TestAMD64Trap(t *testing.T) {
	table, err := NewTable(AMD64)
	if err != nil {
		t.Fatal(err)
	}
	reg := Registers{0: 1, 7: 5, 6: 0x1000, 2: 18, 10: 33, 8: 42, 9: 51}
	c := table.Decode(reg)
	if c.Number != 1 || c.Args != [6]uint64{5, 0x1000, 18, 33, 42, 51} {
		t.Fatal(c)
	}
	s := &session{value: 18}
	if n, err := table.dispatch(t.Context(), c, s); err != nil || n != 18 || s.q.Method != "F2" {
		t.Fatal(n, err, s.q)
	}
}
