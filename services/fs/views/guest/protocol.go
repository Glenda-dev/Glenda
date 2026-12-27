package guest

// Shared by unix-files and views. LLGo compiles each resident as a
// single package, so both link this source but share no mutable globals.

// Fixed directory names are shared by lookup and enumeration. Dynamic PIDs,
// descriptors and PTY numbers are encoded separately.
const (
	devNull = uint64(1<<32) + iota
	devZero
	devRandom
	devURandom
	devConsole
	devTTY
	devSerial
	devTTYOne
	devKmsg
	devVda
	devPtmx
	devPts
	devFD
	devIn
	devOut
	devErr
	devLog
	devRoot
	procRoot
	procSelf
	procFilesystems
	procMounts
	procMeminfo
	procUptime
	procVersion
	procCPU
	procStat
	procNet
	procNetDev
	procNetRoute
	procARP
	procSys
	procKernel
	procHost
	procDomain
	procOSType
	procRelease
	procHotplug
	procDevices
	procPartitions
	procCmdline
	procTaskExe
	procTaskCwd
	procTaskStat
	procStatus
	procTaskCmd
	procTaskEnv
	procTaskFD
	procTaskMounts
	procTaskInfo
	sysRoot
	sysClass
	sysDevices
	sysBlock
	sysVda
	sysVdaSize
	sysVdaDev
	sysNet
	sysEth
	sysLo
	sysMAC
	sysIndex
	sysMTU
	sysCarrier
	sysState
	sysStats
	sysRX
	sysTX
	sysDrops
	sysLoMAC
	sysLoIndex
	sysLoMTU
	sysLoState
	sysLoStats
	sysLoRX
	sysLoTX
	sysRXBytes
	sysTXBytes
	sysLoRXBytes
	sysLoTXBytes
	sysSystem
	sysCPU
	sysOnline
	procTaskSmaps
	procTaskComm
	procRandom
	procBootID
	procTask
	procFDLink
	ptsSlave
	ptsMaster
)

const (
	viewsHandle = 24
	viewsRead   = 1
	viewsWrite  = 2
	viewsLabel  = 3
	viewsMounts = 4
	ramBase     = uint64(1 << 40)
	runRoot     = ramBase + 1
	shmRoot     = ramBase + 2
	tmpRoot     = ramBase + 3
	// Slot zero cannot be a named hash entry. Its full inode number is nonzero.
	lockRoot   = ramBase
	runMount   = 5
	lockMount  = 8
	mountCount = lockMount + 1
)

func mountPoint(i uint64) (string, string, string, uint64) {
	switch i {
	case 0:
		return "/", "ext4", "/dev/vda", 2
	case 1:
		return "/proc", "proc", "proc", procRoot
	case 2:
		return "/sys", "sysfs", "sysfs", sysRoot
	case 3:
		return "/dev", "devtmpfs", "dev", devRoot
	case 4:
		return "/dev/pts", "devpts", "devpts", devPts
	case runMount:
		return "/run", "tmpfs", "tmpfs", runRoot
	case 6:
		return "/dev/shm", "tmpfs", "shm", shmRoot
	case 7:
		return "/tmp", "tmpfs", "tmpfs", tmpRoot
	case lockMount:
		return "/run/lock", "tmpfs", "tmpfs", lockRoot
	}
	return "", "", "", 0
}
