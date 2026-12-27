package guest

func spec(id uint64) (uint64, string, uint64, uint64) {
	switch id {
	case devNull:
		return devRoot, "null", 020666, 0x103
	case devZero:
		return devRoot, "zero", 020666, 0x105
	case devRandom:
		return devRoot, "random", 020666, 0x108
	case devURandom:
		return devRoot, "urandom", 020666, 0x109
	case devConsole:
		return devRoot, "console", 020600, 0x501
	case devTTY:
		return devRoot, "tty", 020666, 0x500
	case devSerial:
		return devRoot, "ttyS0", 020620, 0x440
	case devTTYOne:
		return devRoot, "tty1", 020620, 0x401
	case devKmsg:
		return devRoot, "kmsg", 020600, 0x10b
	case devVda:
		return devRoot, "vda", 060400, 0xfc00
	case devPtmx:
		return devRoot, "ptmx", 020666, 0x502
	case devPts:
		return devRoot, "pts", 0040555, 0
	case devFD:
		return devRoot, "fd", 0120777, 0
	case devIn:
		return devRoot, "stdin", 0120777, 0
	case devOut:
		return devRoot, "stdout", 0120777, 0
	case devErr:
		return devRoot, "stderr", 0120777, 0
	case devLog:
		return devRoot, "log", 0140666, 0
	case devRoot:
		return 2, "dev", 0040555, 0
	case procRoot:
		return 2, "proc", 0040555, 0
	case procSelf:
		return procRoot, "self", 0120777, 0
	case procFilesystems:
		return procRoot, "filesystems", 0100444, 0
	case procMounts:
		return procRoot, "mounts", 0120777, 0
	case procMeminfo:
		return procRoot, "meminfo", 0100444, 0
	case procUptime:
		return procRoot, "uptime", 0100444, 0
	case procVersion:
		return procRoot, "version", 0100444, 0
	case procStat:
		return procRoot, "stat", 0100444, 0
	case procCPU:
		return procRoot, "cpuinfo", 0100444, 0
	case procNet:
		return procRoot, "net", 0040555, 0
	case procNetDev:
		return procNet, "dev", 0100444, 0
	case procNetRoute:
		return procNet, "route", 0100444, 0
	case procARP:
		return procNet, "arp", 0100444, 0
	case procSys:
		return procRoot, "sys", 0040555, 0
	case procKernel:
		return procSys, "kernel", 0040555, 0
	case procHost:
		return procKernel, "hostname", 0100644, 0
	case procDomain:
		return procKernel, "domainname", 0100644, 0
	case procOSType:
		return procKernel, "ostype", 0100444, 0
	case procRelease:
		return procKernel, "osrelease", 0100444, 0
	case procRandom:
		return procKernel, "random", 0040555, 0
	case procBootID:
		return procRandom, "boot_id", 0100444, 0
	case procHotplug:
		return procKernel, "hotplug", 0100644, 0
	case procDevices:
		return procRoot, "devices", 0100444, 0
	case procPartitions:
		return procRoot, "partitions", 0100444, 0
	case procCmdline:
		return procRoot, "cmdline", 0100444, 0
	case procTaskExe:
		return procTask, "exe", 0120777, 0
	case procTaskCwd:
		return procTask, "cwd", 0120777, 0
	case procTaskComm:
		return procTask, "comm", 0100444, 0
	case procTaskStat:
		return procTask, "stat", 0100444, 0
	case procStatus:
		return procTask, "status", 0100444, 0
	case procTaskEnv:
		return procTask, "environ", 0100400, 0
	case procTaskCmd:
		return procTask, "cmdline", 0100444, 0
	case procTaskFD:
		return procTask, "fd", 040500, 0
	case procTaskMounts:
		return procTask, "mounts", 0100444, 0
	case procTaskSmaps:
		return procTask, "smaps", 0100400, 0
	case procTaskInfo:
		return procTask, "mountinfo", 0100444, 0
	case sysRoot:
		return 2, "sys", 0040555, 0
	case sysClass:
		return sysRoot, "class", 0040555, 0
	case sysDevices:
		return sysRoot, "devices", 0040555, 0
	case sysSystem:
		return sysDevices, "system", 0040555, 0
	case sysCPU:
		return sysSystem, "cpu", 0040555, 0
	case sysOnline:
		return sysCPU, "online", 0100444, 0
	case sysBlock:
		return sysRoot, "block", 0040555, 0
	case sysVda:
		return sysBlock, "vda", 0040555, 0
	case sysVdaSize:
		return sysVda, "size", 0100444, 0
	case sysVdaDev:
		return sysVda, "dev", 0100444, 0
	case sysNet:
		return sysClass, "net", 0040555, 0
	case sysEth:
		return sysNet, "eth0", 0040555, 0
	case sysLo:
		return sysNet, "lo", 0040555, 0
	case sysMAC:
		return sysEth, "address", 0100444, 0
	case sysIndex:
		return sysEth, "ifindex", 0100444, 0
	case sysMTU:
		return sysEth, "mtu", 0100444, 0
	case sysCarrier:
		return sysEth, "carrier", 0100444, 0
	case sysState:
		return sysEth, "operstate", 0100444, 0
	case sysStats:
		return sysEth, "statistics", 0040555, 0
	case sysRX:
		return sysStats, "rx_packets", 0100444, 0
	case sysTX:
		return sysStats, "tx_packets", 0100444, 0
	case sysDrops:
		return sysStats, "rx_dropped", 0100444, 0
	case sysLoMAC:
		return sysLo, "address", 0100444, 0
	case sysLoIndex:
		return sysLo, "ifindex", 0100444, 0
	case sysLoMTU:
		return sysLo, "mtu", 0100444, 0
	case sysLoState:
		return sysLo, "operstate", 0100444, 0
	case sysLoStats:
		return sysLo, "statistics", 0040555, 0
	case sysLoRX:
		return sysLoStats, "rx_packets", 0100444, 0
	case sysRXBytes:
		return sysStats, "rx_bytes", 0100444, 0
	case sysTXBytes:
		return sysStats, "tx_bytes", 0100444, 0
	case sysLoRXBytes:
		return sysLoStats, "rx_bytes", 0100444, 0
	case sysLoTXBytes:
		return sysLoStats, "tx_bytes", 0100444, 0
	case sysLoTX:
		return sysLoStats, "tx_packets", 0100444, 0
	}
	return 0, "", 0, 0
}
