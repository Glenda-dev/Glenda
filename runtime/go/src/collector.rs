//! Bounded stop-the-world reference collector. The owner freezes the heap
//! and supplies the registered spans, roots and one scratch word per object.
//! No allocation, pointer dereference or recursion occurs during collection.
use super::{Error, Layout};

/// One live allocation at the beginning of a collection. The base is the
/// address in the managed heap, not necessarily the address of the snapshot.
pub struct Object<'a> {
    pub base: u64,
    pub words: &'a [u64],
    pub layout: Layout<'a>,
}

fn mark(
    objects: &[Object<'_>],
    links: &mut [usize],
    head: &mut usize,
    address: u64,
) -> Result<(), Error> {
    if address == 0 {
        return Ok(());
    }
    let index = objects
        .partition_point(|o| o.base <= address)
        .checked_sub(1)
        .ok_or(Error::Pointer)?;
    let obj = &objects[index];
    if address - obj.base >= obj.layout.bytes as u64 {
        return Err(Error::Pointer);
    }
    // A zero link denotes white. All other links are one-based indices
    // into the pending list, terminated by usize::MAX. Processed objects
    // keep their nonzero link so shared children and cycles are visited once.
    if links[index] == 0 {
        links[index] = *head;
        *head = index + 1;
    }
    Ok(())
}

/// Sweep unreachable objects via their base addresses. Pass only managed
/// roots and allocations sorted by base. Interior pointers retain the entire
/// object. The release callback may enqueue reclamation but must keep the
/// snapshots alive until return. Validation errors leave all objects intact.
pub fn collect(
    objects: &[Object<'_>],
    roots: &[u64],
    scratch: &mut [usize],
    mut release: impl FnMut(u64),
) -> Result<usize, Error> {
    let links = scratch.get_mut(..objects.len()).ok_or(Error::Capacity)?;
    let mut end = 1;
    for obj in objects {
        obj.layout.validate(obj.words)?;
        if obj.base < end || !obj.base.is_multiple_of(8) || obj.words.is_empty() {
            return Err(Error::Layout);
        }
        end = obj
            .base
            .checked_add(obj.layout.bytes as u64)
            .ok_or(Error::Layout)?;
    }
    links.fill(0);
    let mut head = usize::MAX;
    for &root in roots {
        mark(objects, links, &mut head, root)?;
    }
    while head != usize::MAX {
        let index = head - 1;
        head = links[index];
        let obj = &objects[index];
        for (slot, &word) in obj.words[..obj.layout.pointer_bytes / 8].iter().enumerate() {
            if obj.layout.pointer(slot) {
                mark(objects, links, &mut head, word)?;
            }
        }
    }
    let mut count = 0;
    for (obj, &link) in objects.iter().zip(links.iter()) {
        if link == 0 {
            release(obj.base);
            count += 1;
        }
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(base: u64, words: &[u64; 2]) -> Object<'_> {
        Object {
            base,
            words,
            layout: Layout {
                bytes: 16,
                pointer_bytes: 8,
                bitmap: &[1],
            },
        }
    }

    #[test]
    fn cycles_interior_pointers_and_scalar_lookalikes() {
        let heap = [
            pair(16, &[33, 48]),
            pair(32, &[16, 0]),
            pair(48, &[64, 0]),
            pair(64, &[48, 0]),
        ];
        let mut links = [0; 4];
        let mut dead = 0;
        assert_eq!(
            collect(&heap, &[0, 31, 16], &mut links, |base| dead |=
                1 << (base / 16)),
            Ok(2)
        );
        assert_eq!(dead, 0b11000);
        assert_eq!(collect(&heap, &[], &mut links, |_| {}), Ok(4));
    }

    #[test]
    fn invalid_snapshot_never_releases_anything() {
        let heap = [pair(16, &[0, 0]), pair(48, &[32, 0])];
        let reject = |_| panic!("unexpected release");
        assert_eq!(
            collect(&heap, &[48], &mut [0; 2], reject),
            Err(Error::Pointer)
        );
        assert_eq!(
            collect(&heap, &[64], &mut [0; 2], reject),
            Err(Error::Pointer)
        );
        assert_eq!(
            collect(&heap, &[], &mut [0; 1], reject),
            Err(Error::Capacity)
        );
        let overlap = [pair(16, &[0, 0]), pair(24, &[0, 0])];
        assert_eq!(
            collect(&overlap, &[], &mut [0; 2], reject),
            Err(Error::Layout)
        );
    }
}
