package guest

// Linux x86-64 syscall numbers (asm/unistd_64.h) mapped by name to the
// asm-generic numbers used internally by the persona. Zero is a hole:
// io_setup (generic 0) needs an explicit mapping. Legacy calls with different
// signatures are translated explicitly before this lookup.
var x86Numbers = [...]uint16{
	0:   63,  // read
	1:   64,  // write
	3:   57,  // close
	5:   80,  // fstat
	8:   62,  // lseek
	9:   222, // mmap
	10:  226, // mprotect
	11:  215, // munmap
	12:  214, // brk
	13:  134, // rt_sigaction
	14:  135, // rt_sigprocmask
	15:  139, // rt_sigreturn
	16:  29,  // ioctl
	17:  67,  // pread64
	18:  68,  // pwrite64
	19:  65,  // readv
	20:  66,  // writev
	24:  124, // sched_yield
	25:  216, // mremap
	26:  227, // msync
	27:  232, // mincore
	28:  233, // madvise
	29:  194, // shmget
	30:  196, // shmat
	31:  195, // shmctl
	32:  23,  // dup
	35:  101, // nanosleep
	36:  102, // getitimer
	38:  103, // setitimer
	39:  172, // getpid
	40:  71,  // sendfile
	41:  198, // socket
	42:  203, // connect
	43:  202, // accept
	44:  206, // sendto
	45:  207, // recvfrom
	46:  211, // sendmsg
	47:  212, // recvmsg
	48:  210, // shutdown
	49:  200, // bind
	50:  201, // listen
	51:  204, // getsockname
	52:  205, // getpeername
	53:  199, // socketpair
	54:  208, // setsockopt
	55:  209, // getsockopt
	56:  220, // clone
	59:  221, // execve
	60:  93,  // exit
	61:  260, // wait4
	62:  129, // kill
	63:  160, // uname
	64:  190, // semget
	65:  193, // semop
	66:  191, // semctl
	67:  197, // shmdt
	68:  186, // msgget
	69:  189, // msgsnd
	70:  188, // msgrcv
	71:  187, // msgctl
	72:  25,  // fcntl
	73:  32,  // flock
	74:  82,  // fsync
	75:  83,  // fdatasync
	76:  45,  // truncate
	77:  46,  // ftruncate
	79:  17,  // getcwd
	80:  49,  // chdir
	81:  50,  // fchdir
	91:  52,  // fchmod
	93:  55,  // fchown
	95:  166, // umask
	96:  169, // gettimeofday
	97:  163, // getrlimit
	98:  165, // getrusage
	99:  179, // sysinfo
	100: 153, // times
	101: 117, // ptrace
	102: 174, // getuid
	103: 116, // syslog
	104: 176, // getgid
	105: 146, // setuid
	106: 144, // setgid
	107: 175, // geteuid
	108: 177, // getegid
	109: 154, // setpgid
	110: 173, // getppid
	112: 157, // setsid
	113: 145, // setreuid
	114: 143, // setregid
	115: 158, // getgroups
	116: 159, // setgroups
	117: 147, // setresuid
	118: 148, // getresuid
	119: 149, // setresgid
	120: 150, // getresgid
	121: 155, // getpgid
	122: 151, // setfsuid
	123: 152, // setfsgid
	124: 156, // getsid
	125: 90,  // capget
	126: 91,  // capset
	127: 136, // rt_sigpending
	128: 137, // rt_sigtimedwait
	129: 138, // rt_sigqueueinfo
	130: 133, // rt_sigsuspend
	131: 132, // sigaltstack
	135: 92,  // personality
	137: 43,  // statfs
	138: 44,  // fstatfs
	140: 141, // getpriority
	141: 140, // setpriority
	142: 118, // sched_setparam
	143: 121, // sched_getparam
	144: 119, // sched_setscheduler
	145: 120, // sched_getscheduler
	146: 125, // sched_get_priority_max
	147: 126, // sched_get_priority_min
	148: 127, // sched_rr_get_interval
	149: 228, // mlock
	150: 229, // munlock
	151: 230, // mlockall
	152: 231, // munlockall
	153: 58,  // vhangup
	155: 41,  // pivot_root
	157: 167, // prctl
	159: 171, // adjtimex
	160: 164, // setrlimit
	161: 51,  // chroot
	162: 81,  // sync
	163: 89,  // acct
	164: 170, // settimeofday
	165: 40,  // mount
	166: 39,  // umount2
	167: 224, // swapon
	168: 225, // swapoff
	169: 142, // reboot
	170: 161, // sethostname
	171: 162, // setdomainname
	175: 105, // init_module
	176: 106, // delete_module
	179: 60,  // quotactl
	180: 42,  // nfsservctl
	186: 178, // gettid
	187: 213, // readahead
	188: 5,   // setxattr
	189: 6,   // lsetxattr
	190: 7,   // fsetxattr
	191: 8,   // getxattr
	192: 9,   // lgetxattr
	193: 10,  // fgetxattr
	194: 11,  // listxattr
	195: 12,  // llistxattr
	196: 13,  // flistxattr
	197: 14,  // removexattr
	198: 15,  // lremovexattr
	199: 16,  // fremovexattr
	200: 130, // tkill
	202: 98,  // futex
	203: 122, // sched_setaffinity
	204: 123, // sched_getaffinity
	207: 1,   // io_destroy
	208: 4,   // io_getevents
	209: 2,   // io_submit
	210: 3,   // io_cancel
	212: 18,  // lookup_dcookie
	216: 234, // remap_file_pages
	217: 61,  // getdents64
	218: 96,  // set_tid_address
	219: 128, // restart_syscall
	220: 192, // semtimedop
	221: 223, // fadvise64
	222: 107, // timer_create
	223: 110, // timer_settime
	224: 108, // timer_gettime
	225: 109, // timer_getoverrun
	226: 111, // timer_delete
	227: 112, // clock_settime
	228: 113, // clock_gettime
	229: 114, // clock_getres
	230: 115, // clock_nanosleep
	231: 94,  // exit_group
	233: 21,  // epoll_ctl
	234: 131, // tgkill
	237: 235, // mbind
	238: 237, // set_mempolicy
	239: 236, // get_mempolicy
	240: 180, // mq_open
	241: 181, // mq_unlink
	242: 182, // mq_timedsend
	243: 183, // mq_timedreceive
	244: 184, // mq_notify
	245: 185, // mq_getsetattr
	246: 104, // kexec_load
	247: 95,  // waitid
	248: 217, // add_key
	249: 218, // request_key
	250: 219, // keyctl
	251: 30,  // ioprio_set
	252: 31,  // ioprio_get
	254: 27,  // inotify_add_watch
	255: 28,  // inotify_rm_watch
	256: 238, // migrate_pages
	257: 56,  // openat
	258: 34,  // mkdirat
	259: 33,  // mknodat
	260: 54,  // fchownat
	262: 79,  // newfstatat
	263: 35,  // unlinkat
	264: 38,  // renameat
	265: 37,  // linkat
	266: 36,  // symlinkat
	267: 78,  // readlinkat
	268: 53,  // fchmodat
	269: 48,  // faccessat
	270: 72,  // pselect6
	271: 73,  // ppoll
	272: 97,  // unshare
	273: 99,  // set_robust_list
	274: 100, // get_robust_list
	275: 76,  // splice
	276: 77,  // tee
	277: 84,  // sync_file_range
	278: 75,  // vmsplice
	279: 239, // move_pages
	280: 88,  // utimensat
	281: 22,  // epoll_pwait
	283: 85,  // timerfd_create
	285: 47,  // fallocate
	286: 86,  // timerfd_settime
	287: 87,  // timerfd_gettime
	288: 242, // accept4
	289: 74,  // signalfd4
	290: 19,  // eventfd2
	291: 20,  // epoll_create1
	292: 24,  // dup3
	293: 59,  // pipe2
	294: 26,  // inotify_init1
	295: 69,  // preadv
	296: 70,  // pwritev
	297: 240, // rt_tgsigqueueinfo
	298: 241, // perf_event_open
	299: 243, // recvmmsg
	300: 262, // fanotify_init
	301: 263, // fanotify_mark
	302: 261, // prlimit64
	303: 264, // name_to_handle_at
	304: 265, // open_by_handle_at
	305: 266, // clock_adjtime
	306: 267, // syncfs
	307: 269, // sendmmsg
	308: 268, // setns
	309: 168, // getcpu
	310: 270, // process_vm_readv
	311: 271, // process_vm_writev
	312: 272, // kcmp
	313: 273, // finit_module
	314: 274, // sched_setattr
	315: 275, // sched_getattr
	316: 276, // renameat2
	317: 277, // seccomp
	318: 278, // getrandom
	319: 279, // memfd_create
	320: 294, // kexec_file_load
	321: 280, // bpf
	322: 281, // execveat
	323: 282, // userfaultfd
	324: 283, // membarrier
	325: 284, // mlock2
	326: 285, // copy_file_range
	327: 286, // preadv2
	328: 287, // pwritev2
	329: 288, // pkey_mprotect
	330: 289, // pkey_alloc
	331: 290, // pkey_free
	332: 291, // statx
	333: 292, // io_pgetevents
	334: 293, // rseq
}

func x86Number(n uint64) uint64 {
	if n == 206 { // io_setup
		return 0
	}
	if n < uint64(len(x86Numbers)) && x86Numbers[n] != 0 {
		return uint64(x86Numbers[n])
	}
	// Since pidfd_send_signal, new common syscalls share their numbers.
	// Reject x32, private entries, and holes below the common range.
	if n >= 424 && n <= 511 {
		return n
	}
	return ^uint64(0)
}

// The register indices are relative to a service page, not to a Linux
// ucontext. The x86 trap frame follows hardware register numbering.
const (
	xAX       = 32
	xCX       = 33
	xDX       = 34
	xBX       = 35
	xSP       = 36
	xBP       = 37
	xSI       = 38
	xDI       = 39
	x8        = 40
	x9        = 41
	x10       = 42
	x11       = 43
	x12       = 44
	x13       = 45
	x14       = 46
	x15       = 47
	x86Legacy = 1024
)

type x86Call struct{ n, a, b, c, d, e, f uint64 }

// Keep the real register image intact for clone and syscall restart.
// Translated calls go through the same task, credential and wait machinery
// as the asm-generic ABI. Unused legacy argument slots must not leak into
// their newer *at/flags counterparts.
func decodeX86(raw, a, b, c, d, e, f uint64) x86Call {
	const cwd = ^uint64(99)
	switch raw {
	case 2: // open
		return x86Call{56, cwd, a, b, c, 0, 0}
	case 4, 6: // stat, lstat
		return x86Call{79, cwd, a, b, (raw - 4) << 7, 0, 0}
	case 21: // access
		return x86Call{48, cwd, a, b, 0, 0, 0}
	case 22: // pipe
		return x86Call{59, a, 0, 0, 0, 0, 0}
	case 33: // dup2
		if a != b {
			return x86Call{24, a, b, 0, 0, 0, 0}
		}
	case 56: // clone: x86 passes child_tid before tls
		return x86Call{220, a, b, c, e, d, 0}
	case 57: // fork
		return x86Call{220, 17, 0, 0, 0, 0, 0}
	case 58: // vfork
		return x86Call{220, 0x4111, 0, 0, 0, 0, 0}
	case 82: // rename
		return x86Call{38, cwd, a, cwd, b, 0, 0}
	case 83: // mkdir
		return x86Call{34, cwd, a, b, 0, 0, 0}
	case 84: // rmdir
		return x86Call{35, cwd, a, 0x200, 0, 0, 0}
	case 85: // creat
		return x86Call{56, cwd, a, 0x241, b, 0, 0}
	case 86: // link
		return x86Call{37, cwd, a, cwd, b, 0, 0}
	case 87: // unlink
		return x86Call{35, cwd, a, 0, 0, 0, 0}
	case 88: // symlink
		return x86Call{36, a, cwd, b, 0, 0, 0}
	case 89: // readlink
		return x86Call{78, cwd, a, b, c, 0, 0}
	case 90: // chmod
		return x86Call{53, cwd, a, b, 0, 0, 0}
	case 92, 94: // chown, lchown
		return x86Call{54, cwd, a, b, c, (raw - 92) << 7, 0}
	case 111: // getpgrp
		return x86Call{155, 0, 0, 0, 0, 0, 0}
	case 133: // mknod
		return x86Call{33, cwd, a, b, c, 0, 0}
	case 213: // epoll_create
		if int32(a) > 0 {
			return x86Call{20, 0, 0, 0, 0, 0, 0}
		}
	case 232: // epoll_wait
		return x86Call{22, a, b, c, d, 0, 0}
	case 253: // inotify_init
		return x86Call{26, 0, 0, 0, 0, 0, 0}
	case 282: // signalfd has no flags argument
		return x86Call{74, a, b, c, 0, 0, 0}
	case 284: // eventfd
		return x86Call{19, a, 0, 0, 0, 0, 0}
	case 7, 23, 34, 37, 158, 201: // poll, select, pause, alarm, arch_prctl, time
	default:
		return x86Call{x86Number(raw), a, b, c, d, e, f}
	}
	return x86Call{x86Legacy + raw, a, b, c, d, e, f}
}
