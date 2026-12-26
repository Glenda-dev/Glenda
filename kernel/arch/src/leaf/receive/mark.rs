//! The signed Receive has yielded its pair a second time. The owner keeps
//! module code stopped and alternates Rust writes with bounded trace steps.
use super::*;
use glenda_go_runtime::heap::Color;

pub(super) fn parked(
    c: &mut Carrier<'_, '_>,
    e: &Executor<'_, 2>,
    task: Task,
    root: Allocation,
    generation: u64,
) {
    require(e.phase(task) == Ok(Phase::Suspended) && c.shadow == 0 && c.suspended == 0);
    let child = c.live_child;
    let old = c.heap.allocate(NODE).unwrap();
    c.heap.link(child, 0, Some(old)).unwrap();
    let mut storage = [0];
    let roots = e.roots(&mut storage).unwrap();
    require(roots == [c.parameter] && c.parameter == c.heap.address(root).unwrap() + 8);
    let mut cycle = c.heap.begin_mark(roots).unwrap();
    require(cycle.color(root) == Ok(Color::Gray) && cycle.color(child) == Ok(Color::White));

    // The allocation starts black. Copying the real root into it must
    // shade the child before the collector scans either object.
    let fresh = cycle.allocate(NODE).unwrap();
    let born_black = usize::from(cycle.color(fresh) == Ok(Color::Black));
    cycle.copy(fresh, root).unwrap();
    let copied = cycle.heap().read(fresh).unwrap();
    require(copied == [cycle.heap().address(child).unwrap(), 11]);
    let new_gray = usize::from(cycle.color(child) == Ok(Color::Gray));
    require(cycle.color(old) == Ok(Color::White));
    require(cycle.replace_pointer(child, 0, Some((old, 0)), None) == Ok(true));
    let old_gray = usize::from(cycle.color(old) == Ok(Color::Gray));
    require(born_black == 1 && new_gray == 1 && old_gray == 1);

    let mut steps = cycle.step(1).unwrap();
    cycle.clear(fresh).unwrap();
    let cleared = cycle
        .heap()
        .read(fresh)
        .unwrap()
        .into_iter()
        .filter(|&v| v == 0)
        .count();
    steps += cycle.step(1).unwrap();
    require(steps == 2 && cleared == copied.len());
    // Leave the last gray object to the final pause. Neither temporary
    // object is reachable from the suspended pair at this point.
    let final_roots = e.roots(&mut storage).unwrap();
    require(final_roots == [c.parameter] && e.phase(task) == Ok(Phase::Suspended));
    let swept = cycle.finish(final_roots).unwrap();
    let kept = c.heap.live_count();
    require(swept == 0 && kept == 4 && c.heap.read(old).is_ok());
    let reclaimed = c.heap.sweep(final_roots).unwrap();
    let stale = [old, fresh]
        .into_iter()
        .filter(|&a| c.heap.link(child, 0, Some(a)) == Err(Error::Stale))
        .count();
    require(reclaimed == 2 && stale == 2 && c.heap.live_count() == 2);
    require(c.heap.read(root) == Ok(copied) && c.heap.read(child).unwrap()[0] == 0);
    log(format_args!(
        "GLENDA:GO_MARK generation={generation} roots={} born_black={born_black} new_gray={new_gray} old_gray={old_gray} steps={steps} cleared={cleared} swept={swept} kept={kept} reclaimed={reclaimed} stale={stale}",
        final_roots.len()
    ));
}
