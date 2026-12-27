//go:build glenda

// The control participant runs inside a native Glenda address space. All peer
// connections and durable updates go through its signed provider set.
package main

import (
	"context"
	"crypto/tls"
	"crypto/x509"
	"encoding/json"
	"fmt"
	"runtime"
	"time"

	"glenda/runtime/gonative/platform"
	"glenda/services/management/system/node"
	"glenda/services/network/network/stream"
	"glenda/services/network/portal/rnic"
	"glenda/services/storage/remote"
	"glenda/tests/cluster/pairtest"
)

type deployment struct {
	Self                     uint64
	Cluster, App             [16]byte
	Fresh                    bool
	GoSMP                    int
	Certificate, Private, CA []byte
	Profile, Web             uint8
	Workload                 string
	IsolatedRC               bool
	Transfer                 uint16
	HoldPersona              bool
	WebLibc                  bool
	WebShared                bool
	WebFaults                bool
	PrivateMemory            bool
	PrivateHolds             bool
	FSHandles                uint64
}

// The runtime emits println's newline as a second write. A resumed app can
// insert its own log between those calls. Keep each receipt in one B2 write.
func logf(format string, args ...any) { print(fmt.Sprintf(format+"\n", args...)) }

func main() {
	if err := run(); err != nil {
		logf("GLENDA:NODE failure %v", err)
		runtime.GlendaStop(1)
	}
}
func run() error {
	id, data, err := platform.Boot()
	if err != nil {
		return err
	}
	var spec deployment
	if err = json.Unmarshal(data, &spec); err != nil {
		return err
	}
	if spec.Self != id || spec.Cluster == [16]byte{} || spec.Profile > 1 || spec.IsolatedRC != (spec.Profile == 1) {
		return fmt.Errorf("invalid node grant")
	}
	if spec.GoSMP != 0 {
		cpus, procs := runtime.NumCPU(), runtime.GOMAXPROCS(0)
		if spec.Workload != "membership" || spec.Profile != 0 || spec.Transfer != 1 ||
			spec.App != [16]byte{} || cpus < 2 || cpus != spec.GoSMP || procs != cpus {
			return fmt.Errorf("invalid Go SMP membership configuration cpus=%d procs=%d", cpus, procs)
		}
		logf("GLENDA:NODE go-smp id=%d cpus=%d procs=%d", id, cpus, procs)
	}
	if spec.PrivateMemory && (id == 3 || spec.App == [16]byte{} || spec.Transfer < 1 || spec.Transfer > 3 ||
		(spec.Profile == 0) != (spec.Transfer == 1) || spec.Web != 0 ||
		(spec.Workload != "move" && spec.Workload != "move-queued" && spec.Workload != "move-claim")) {
		return fmt.Errorf("invalid private memory assignment")
	}
	if spec.PrivateHolds && (!spec.PrivateMemory || spec.Profile != 1 || !spec.Fresh) {
		return fmt.Errorf("invalid private admission grant")
	}
	if spec.FSHandles != 0 && (id == 3 || !spec.Fresh || spec.App == [16]byte{} ||
		(spec.Workload != "move" && spec.Workload != "move-queued" && spec.Workload != "move-claim")) {
		return fmt.Errorf("invalid handle table assignment")
	}
	if spec.WebFaults && ((id != 1 && id != 2) || spec.WebLibc || spec.Workload != "nginx" || spec.Web != 12 ||
		spec.Transfer != 1 || spec.App == [16]byte{}) {
		return fmt.Errorf("invalid web interruption grant")
	}
	if spec.WebShared && !spec.WebLibc {
		return fmt.Errorf("shared words require libc migration grant")
	}
	if spec.WebLibc && ((id != 1 && id != 2) || spec.Workload != "nginx" || spec.Web != 12 ||
		spec.Transfer != 1 || spec.App == [16]byte{}) {
		return fmt.Errorf("invalid libc migration grant")
	}
	if spec.HoldPersona && (id != 2 || !spec.Fresh || spec.Transfer != 1 || spec.Web != 0 ||
		(spec.Workload != "persona" && spec.Workload != "linux-nginx")) {
		return fmt.Errorf("invalid Linux Persona hold")
	}
	cert, err := tls.X509KeyPair(spec.Certificate, spec.Private)
	if err != nil {
		return err
	}
	roots := x509.NewCertPool()
	if !roots.AppendCertsFromPEM(spec.CA) {
		return fmt.Errorf("invalid deployment root")
	}
	logf("GLENDA:NODE configured id=%d clock=%d fresh=%t profile=%d", id, time.Now().Unix(), spec.Fresh, spec.Profile)
	net, err := platform.NewNetwork(id)
	if err != nil {
		return fmt.Errorf("network: %w", err)
	}
	defer net.Close()
	disk := new(platform.Volume)
	local := &platform.Store{Disk: disk}
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	cfg := node.Config{Self: id, Manifest: node.Three(spec.Cluster), RequireManifest: true, Fresh: spec.Fresh, Disk: local,
		Certificate: cert, Roots: roots, Profile: spec.Profile, Dial: net.Dial, Accept: net.Accept, Logf: logf}
	if spec.IsolatedRC {
		bar, err := platform.RNIC()
		if err != nil {
			return fmt.Errorf("RNIC grant: %w", err)
		}
		cfg.RCDevice, err = rnic.New(bar, id)
		if err != nil {
			return fmt.Errorf("RNIC header: %w", err)
		}
		logf("GLENDA:NODE RNIC authorized id=%d bytes=%d", id, len(bar))
	}
	var exercise *remote.Exercise
	var client *program
	var web *nginxProgram
	var part *partitionProbe
	var cuts *controlCuts
	var imports *importCensus
	var pairs *pairtest.Runner
	var linux *personaProgram
	var keeper *keeperProgram
	var sockets *stream.Exercise
	switch spec.Workload {
	case "volume", "handles", "review", "async", "handoff", "nginx", "move", "move-queued", "move-claim", "linux-keeper", "linux-keeper-worker":
		exercise, err = remote.NewExercise(id, disk, logf)
		if err != nil {
			return err
		}
		if spec.Workload == "handles" || spec.Workload == "review" {
			exercise.EnableHandles()
		}
		if spec.Workload == "handoff" || spec.Workload == "nginx" || spec.Workload == "linux-keeper" || spec.Workload == "linux-keeper-worker" {
			sockets, err = configureStream(ctx, &cfg, net, exercise)
			if err != nil {
				return err
			}
			defer sockets.Close()
		}
		cfg.Business = exercise.Configure(cfg.Business)
		if spec.Workload == "review" {
			if id == 2 {
				imports = new(importCensus)
				if err = exercise.Register("imports", imports); err != nil {
					return err
				}
				imports.wrap(&cfg)
			}
		} else if spec.Workload == "linux-keeper" || spec.Workload == "linux-keeper-worker" {
			keeper, err = configureKeeper(&cfg, spec, exercise, sockets)
			if err != nil {
				return err
			}
		} else if spec.Workload == "nginx" {
			web, err = configureNginx(ctx, &cfg, spec, exercise, sockets)
			if err != nil {
				return err
			}
		} else if spec.Workload != "volume" && spec.Workload != "handles" && spec.Workload != "handoff" {
			client, err = configureProgram(&cfg, spec, exercise, disk)
			if err != nil {
				return err
			}
		}
	case "persona", "linux-nginx":
		linux, err = configurePersona(&cfg, spec)
		if err != nil {
			return err
		}
	case "cuts", "cuts-hold", "cuts-resume":
		cuts, err = configureCuts(&cfg, disk)
		if err != nil {
			return err
		}
		cuts.hold = spec.Workload == "cuts-hold"
		cuts.resume = spec.Workload == "cuts-resume"
	case "partition":
		part = configurePartition(&cfg)
	case "pairs":
		pairs = pairtest.New(id, spec.Profile, logf)
		cfg.Business = pairs.Config()
	case "membership":
	default:
		return fmt.Errorf("unknown cluster workload %q", spec.Workload)
	}
	cfg.Business = vectors(cfg.Business, id, spec.Profile)
	n, err := node.Open(ctx, cfg)
	if err != nil {
		return fmt.Errorf("membership: %w", err)
	}
	defer n.Close()
	if cuts != nil {
		cuts.attach(n)
	}
	if pairs != nil {
		pairs.Attach(n)
	}
	if web != nil {
		web.attach(n)
	}
	if linux != nil {
		linux.attach(n)
	}
	if part != nil {
		part.attach(n)
	}
	logf("GLENDA:NODE member=%d transport=virtio-net", id)
	if exercise != nil {
		exercise.Attach(n)
		if sockets != nil {
			sockets.Attach(n)
		}
	}
	if client != nil {
		client.attach(n)
	}
	var done chan error
	ready := false
	for {
		st := n.Status()
		if st.Err != nil {
			return st.Err
		}
		if st.Valid && st.Normal == 2 && st.Boot != 0 {
			if !ready {
				logf("GLENDA:NODE online id=%d boot=%d leader=%d term=%d commit=%d applied=%d version=%d profile=%d", id, st.Boot, st.Leader, st.Term, st.Commit, st.Applied, st.Version, spec.Profile)
				ready = true
				if done == nil {
					done = make(chan error, 1)
					go func() {
						task, cancel := context.WithTimeout(ctx, 180*time.Second)
						defer cancel()
						err := n.WaitFresh(task)
						if err == nil {
							err = checkVectors(task, n, spec.Profile)
						}
						if err == nil && linux != nil {
							err = linux.run(task, id)
						}
						if err == nil && keeper != nil {
							err = keeper.run(task, n)
						}
						if err == nil && cuts != nil {
							err = cuts.run(task)
						}
						if err == nil && pairs != nil {
							err = pairs.Run(task)
						}
						if err == nil && part != nil {
							err = part.run(task)
						}
						if err == nil && exercise != nil {
							err = n.WaitFresh(task)
						}
						if err == nil && imports != nil {
							err = imports.prepare(n, disk)
						}
						if err == nil && spec.Workload == "review" {
							err = reviewCuts(task, id, exercise)
						}
						if err == nil && web != nil {
							// The deadline above bounds admission and the initial
							// probes. The HTTP service and its waits belong to the
							// node, including after the source has disconnected.
							err = web.run(ctx, id)
						}
						if err == nil && client != nil {
							err = client.run(task, id)
						}
						if err == nil && (spec.Workload == "volume" || spec.Workload == "handles" || spec.Workload == "handoff") {
							err = handoff(task, id, exercise, sockets)
						}
						done <- err
					}()
				}
			}
		} else if ready {
			logf("GLENDA:NODE changed id=%d confirmed=%t connected=%d normal=%d", id, st.Valid, st.Connected, st.Normal)
			ready = false
		}
		select {
		case err := <-done:
			if err != nil {
				return fmt.Errorf("workload: %w", err)
			}
			logf("GLENDA:NODE completed id=%d workload=%s", id, spec.Workload)
		case <-time.After(100 * time.Millisecond):
		}
	}
}
