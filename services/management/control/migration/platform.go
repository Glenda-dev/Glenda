package migration

// Platform is a local adapter. Stop and Install return a node-private
// [stopID,execGen,seq]. Only the user context may cross the association.
type Platform interface {
	Stop(pid, tid uint64) (ctx []byte, w [3]uint64, err error)
	Install(pid, tid uint64, ctx []byte) (w [3]uint64, err error)
	Resume(pid, tid, runGen uint64, w [3]uint64) error
	InspectStart(pid, tid, runGen uint64) (started, known bool)
	Retire(pid, tid uint64, w [3]uint64) error
	Regions(pid uint64) ([][4]uint64, error)
	Bind(pid, va, length, flags, off, managerEpoch, allocGen, joinGen, mode uint64) error
	Flush(pid, va, length uint64) error
	ReadPage(pid, va uint64, dst []byte) error
	WritePage(pid, va uint64, src []byte) error
}
