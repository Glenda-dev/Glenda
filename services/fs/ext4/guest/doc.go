// Package guest accesses the clean Alpine ext4 profile from a resident block
// grant. Entry is synchronous, little-endian and allocation free. All page
// indices below count 64-bit words. The grant owner must authorize and pin
// the disjoint address ranges for the entire call, serialize access, check
// credentials and resolve paths outside this module. All names are single
// components of 1..255 bytes. Adjacent strings are packed without NUL bytes.
//
// # Writes
//
// The caller supplies a private writable disk window and a one-bit-per-block dirty
// bitmap at [20]. The service ORs bit (block number mod 8) of byte (block
// number / 8) for every modified 4096-byte block. [19] is the current Unix
// time in seconds. An optional shared aligned uint64 at [31] tracks the
// number of distinct dirty blocks other than block zero until checkpoint.
// The storage owner initializes it with the bitmap and clears both together.
// New objects take uid and gid from [11] and [12].
//
//   - 6 writes [6] bytes from the buffer to inode [4] at offset [5]. Returns
//     the number written, possibly short if allocation failed after progress.
//   - 7 creates a regular file, Unix socket or directory in parent [4] with full mode [5]
//     and [6] name bytes in the buffer. Returns the new inode.
//   - 8 truncates regular inode [4] to size [5], extending with holes.
//   - 9 unlinks [6] name bytes in parent [4]. Set [5] to 1 for rmdir,
//     otherwise 0. Last-link removal of a held inode links it into the
//     superblock orphan list until its final reference is released.
//   - 19 acquires a reference to inode [4] and 20 releases one. One
//     resident instance backs one volume. Op 1 starts a fresh session
//     after checkpoint replay and reclaims any verified orphan chain
//     when a writable dirty bitmap is supplied. Never remount a live
//     session. Close references before unmounting.
//   - 10 links inode [5] under parent [4] with [6] name bytes. Returns [5].
//   - 11 renames from parent [4] to parent [5]. The buffer holds [6] source
//     name bytes followed by [7] destination name bytes. Replaces an existing
//     compatible target, including an empty directory.
//   - 12 creates a symlink in parent [4] using [6] name bytes followed by [7]
//     target bytes (1..4095). Returns the new inode.
//   - 13 updates inode [4]. Bits 0..5 of [5] select mode [9], uid [11], gid
//     [12], atime [15], mtime [16], ctime [17]. File type is preserved.
//   - 14 sets an inline user attribute on inode [4]. [5] is 0 for upsert,
//     1 for create or 2 for replace. Supply [6] bytes of full name including
//     "user." followed by [7] bytes of value.
//   - 15 gets [6] name bytes on inode [4]. 16 lists names on [4] with NUL
//     terminators. Both return byte count and write at buffer offset zero,
//     using [7] as result capacity. Zero queries size. Neither requires [20].
//   - 17 removes the [6]-byte user attribute name from inode [4].
//
// Unspecified success results are zero. On negative errno, no logical
// mutation has been published on a valid volume, but allocator bookkeeping
// and unused space can change during rollback. Preserve dirty bits even
// after errors. Never expose an in-progress mutation. The owner must commit
// the complete marked set atomically with journal and flush ordering before
// claiming persistence. This module does not flush, replay or acknowledge
// durability. A dirty volume is refused.
//
// Writes require the verified 256 MiB flex-group geometry, 32-byte extra
// inode header, linear directories, and initialized extents in the root or
// one external leaf (340 entries). Attribute mutation supports only packed
// inline user entries. The caller supplies an integrity-checked volume.
// Runtime metadata checks are not a replacement for cross-reference checks
// of block ownership and allocation by a filesystem checker.
package guest
