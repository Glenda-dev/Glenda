//go:build glenda

package main

import (
	"context"
	"errors"
	"net"
	"time"

	"glenda/runtime/gonative/platform"
	"glenda/services/management/control"
	"glenda/services/management/system/node"
	"glenda/services/network/network/stream"
	"glenda/services/storage/remote"
)

func configureStream(ctx context.Context, c *node.Config, network *platform.Network, volume *remote.Exercise) (*stream.Exercise, error) {
	var listener net.Listener
	var err error
	if c.Self == 3 {
		listener, err = network.ListenHTTP(ctx)
		if err != nil {
			return nil, err
		}
	}
	service, err := stream.NewExercise(c.Self, listener, logf)
	if err != nil {
		return nil, err
	}
	if err = volume.Register("streams", service); err != nil {
		return nil, err
	}
	c.Business = service.Configure(c.Business)
	return service, nil
}

func handoff(ctx context.Context, id uint64, volume *remote.Exercise, sockets *stream.Exercise) error {
	workers := make(chan error, 2)
	go func() { workers <- volume.Run(ctx) }()
	count := 1
	if sockets != nil {
		count++
		go func() { workers <- sockets.Run(ctx) }()
	}
	for range count {
		select {
		case err := <-workers:
			if err != nil {
				return err
			}
		case <-ctx.Done():
			return ctx.Err()
		}
	}
	if id != 1 {
		return nil
	}
	// An inherited stream can still be in flight when the old worker returns.
	// Review remains closed until all sources attest a stable inventory.
	for {
		err := volume.Review(ctx)
		if !errors.Is(err, control.ErrAgain) {
			return err
		}
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-time.After(100 * time.Millisecond):
		}
	}
}
