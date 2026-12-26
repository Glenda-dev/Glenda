package nginx

import (
	"context"

	"glenda/services/management/control"
	m "glenda/services/management/control/migration"
)

// InterruptReceipts is an explicit deployment option. It affects the local
// control caller and the migration command endpoint, never HTTP or the
// application's own responses. Set it before installing the service.
func (x *Movement) InterruptReceipts() error {
	if x.mode != 12 || x.started.Load() {
		return control.ErrDenied
	}
	x.faults = true
	x.s.authority.traceCopies = true
	return nil
}

type interruptedDependency struct{ *Movement }

// Discard the first successful local handoff receipt. The first transition
// really ran. Reconcile it against the identical signed plan, including the
// operation, requester epochs and thread. A repeated plan must produce no
// additional wait generation, mount or descriptor rebind.
func (d interruptedDependency) step(ctx context.Context, plan m.Plan, step string, f func(context.Context, m.Plan) error) error {
	if err := f(ctx, plan); err != nil {
		return err
	}
	cfg := d.s.cfg
	log := func(result string) {
		cfg.Log("GLENDA:WEB receipt node=%d tid=%d step=%s op=%d:%d %s", cfg.Local, plan.Thread.Sub, step, plan.Operation.Epoch, plan.Operation.Serial, result)
	}
	log("UNKNOWN")
	if err := ctx.Err(); err != nil {
		return err
	}
	if !cfg.Admit() {
		return control.ErrDenied
	}
	if err := f(ctx, plan); err != nil {
		return err
	}
	log("reconciled")
	return nil
}
func (d interruptedDependency) PrepareMove(ctx context.Context, plan m.Plan) error {
	return d.step(ctx, plan, "prepare", d.Movement.PrepareMove)
}
func (d interruptedDependency) CommitMove(ctx context.Context, plan m.Plan) error {
	return d.step(ctx, plan, "commit", d.Movement.CommitMove)
}
