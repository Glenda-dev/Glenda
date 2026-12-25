//go:build glenda_crc32c_snapshots

package guest

// A verified directory snapshot can beat a dependent 4 KiB CRC chain.
// The existing cache compares every byte before accepting a hit.
const cacheHardwareLeaf = true
