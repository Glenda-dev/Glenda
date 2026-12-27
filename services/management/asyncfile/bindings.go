package asyncfile

import (
	"slices"
	"time"

	"glenda/services/management/control"
	"glenda/services/management/control/migration"
	"glenda/services/network/portal"
)

// These entries describe method ceilings. In particular the file session
// still requires the original Open, Claim and confirmed provider binding.
// A new association cannot mint a new branch on behalf of a rebooted peer.
type bindings struct {
	client, provider portal.Peer
	scope            migration.HandleScope
	table            *migration.HandleTable
	routes           [5]portal.Binding
}

func normalized(a *portal.Association) (portal.Peer, portal.Peer) {
	client, provider := a.Self(), a.Peer()
	if client.Node != 1 {
		return provider, client
	}
	return client, provider
}

func (e *Endpoint) provision(a *portal.Association) bool {
	client, provider := normalized(a)
	if t := e.catalog.Load(); t != nil {
		return t.client == client && t.provider == provider
	}
	e.issue.Lock()
	defer e.issue.Unlock()
	if t := e.catalog.Load(); t != nil {
		return t.client == client && t.provider == provider
	}
	var start time.Time
	if e.trace {
		start = time.Now()
	}
	t, err := e.newBindings(client, provider)
	if err != nil {
		return false
	}
	e.catalog.Store(t)
	if e.trace {
		e.cfg.Log("GLENDA:HANDLES installed node=%d aliases=%d fixed=3 digest=%x elapsed_ns=%d", e.cfg.Local, e.cfg.FSHandles, t.table.Seal(), time.Since(start).Nanoseconds())
	}
	return true
}

func (e *Endpoint) newBindings(client, provider portal.Peer) (*bindings, error) {
	if client.Node != 1 || client.Boot == 0 || provider.Node != e.cfg.Provider || provider.Boot == 0 || client.Boot == provider.Boot {
		return nil, portal.ErrDenied
	}
	t := &bindings{client: client, provider: provider}
	ceiling := e.ceiling(client, provider, fs)
	t.scope = migration.HandleScope{
		Root:  migration.Ref{ID: migration.ID{Issuer: client.Boot, Serial: namespace + 9}, Sub: e.cfg.PID},
		Actor: migration.ID(ceiling.Actor), Partition: migration.ID(ceiling.Partition), Generation: 1, ClientEpoch: e.cfg.Epoch,
	}
	numbers := make([]uint64, e.cfg.FSHandles)
	for i := range numbers {
		numbers[i] = uint64(i)<<32 | 42
	}
	groups := []migration.HandleGroup{
		{Numbers: numbers, Binding: ceiling},
		{Numbers: []uint64{45}, Binding: e.ceiling(client, provider, file)},
		{Numbers: []uint64{7}, Binding: e.ceiling(client, provider, memory)},
		{Numbers: []uint64{43}, Binding: e.ceiling(client, provider, event)},
	}
	var err error
	t.table, err = migration.NewHandleTable(t.scope, groups)
	if err != nil {
		return nil, err
	}
	for i, g := range groups {
		k := i + 1
		t.routes[k], err = t.table.Resolve(t.scope.Actor, t.scope.Partition, g.Numbers[0], methods[k][0])
		if err != nil {
			return nil, err
		}
	}
	return t, nil
}

// ReadyHandles verifies the live peer and seals the process table before launch.
func (e *Endpoint) ReadyHandles() error {
	if e.link() == nil {
		return control.ErrAgain
	}
	return nil
}

// HandleCut refuses to carry this table to a different peer or boot.
func (e *Endpoint) HandleCut(from, to migration.Peer) (migration.Digest, error) {
	var start time.Time
	if e.trace {
		start = time.Now()
	}
	t := e.catalog.Load()
	if t == nil || migration.Peer(t.client) != from || migration.Peer(t.provider) != to {
		return migration.Digest{}, control.ErrDenied
	}
	seal := t.table.Seal()
	if e.trace {
		e.cfg.Log("GLENDA:HANDLES cut node=%d from=%d to=%d total=%d digest=%x elapsed_ns=%d",
			e.cfg.Local, from.Boot, to.Boot, t.table.Len(), seal, time.Since(start).Nanoseconds())
	}
	return seal, nil
}

func (e *Endpoint) binding(a *portal.Association, k int) portal.Binding {
	t := e.catalog.Load()
	client, provider := normalized(a)
	if t == nil || t.client != client || t.provider != provider || k < 1 || k >= len(t.routes) {
		return portal.Binding{}
	}
	return t.routes[k]
}

func (e *Endpoint) canOpen(number uint64) bool {
	t := e.catalog.Load()
	if t == nil {
		return false
	}
	var start time.Time
	if e.trace {
		start = time.Now()
	}
	b, err := t.table.Resolve(t.scope.Actor, t.scope.Partition, number, 1)
	grant := t.routes[fs]
	if err != nil || b.Object != grant.Object || b.OwnerGen != grant.OwnerGen || b.Protocol != grant.Protocol ||
		b.Branch != grant.Branch || b.BranchGen != grant.BranchGen || !slices.Equal(b.Methods, grant.Methods) {
		return false
	}
	if e.trace {
		e.cfg.Log("GLENDA:HANDLES resolve fs=%d aliases=%d elapsed_ns=%d", number, e.cfg.FSHandles, time.Since(start).Nanoseconds())
	}
	return true
}
