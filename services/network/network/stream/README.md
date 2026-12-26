# Stream group endpoint

This package is part of the network service. The provider on C owns the
listener, connected sockets and unread queues. A and B bind a previously
registered group. A connection number selects a socket in that group and
cannot grant access by itself. The published interface and its digest live
under [interfaces/stream](../../../../interfaces/stream).

* `New(Config)` accepts a real `net.Listener` on the provider. Clients
  leave it nil. Authorize checks the provisioned group, active branch,
  actor, rights and protocol snapshot. Assign additionally checks the
  destination boot and authorized executor.
* Compose Configure with other Portal handlers. After attaching a local
  node, Bind obtains a per-association sid. The Client exposes Accept,
  Send, TrySend, Receive, Poll, Peer, SetNoDelay, Shutdown, Close, Assign
  and Unbind. TrySend performs one provider write and reports ErrAgain
  when the send queue has no space. Poll uses the provider’s Writable
  method. Providers without the Nonblocking interface do not advertise
  write readiness and return an unsupported error from TrySend.
  Poll on subnumber zero checks the listener and requires accept rights.
  Peer returns the IPv4 address and port observed by C. SetNoDelay changes
  TCP_NODELAY on C and reports unsupported sockets explicitly.
  Invoke accepts a preexisting operation number. Send and receive transfer at most
  128 KiB per submission. Nonblock, Peek, WaitAll and Inherited are typed
  service flags. A Unix adapter must translate platform-specific flag
  numbers and errors.
* A bounded receive queue on C retains unconsumed data. Peek does not
  advance the cursor. WaitAll preserves a legal short prefix at EOF.
  Assign requires no pending socket operation, changes the only authorized
  executor and queues the existing socket for Accept with Inherited. C
  keeps TCP state throughout. No data is copied into a replacement socket.
* A full operation history refuses new deduplicated work at 8192 entries.
  Poll, Peer and SetNoDelay are idempotent and consume no history entry. This bounded
  implementation retains the operation fingerprint and terminal result.
  A lost association cannot reissue an expired output token. The provider
  returns UNKNOWN when it cannot supply that original output.
* NewExercise supplies a small HTTP/1.1 GET workload in Go. A answers
  /first over one persistent connection. After A leaves, B answers /next
  on that connection, then /new on a new connection. The endpoint can
  participate in `remote.Exercise.Register` as a Census. It does not run
  Nginx, serve general HTTP, implement arbitrary POSIX socket semantics
  or migrate TCP control blocks.

The provider records a numbered call before attempting a nonblocking
accept, send or receive. It can return a definitive result on the initial
INVOKE for a short write, an empty queue, EOF or a successful accept.
Blocking operations and nonempty receive transfers continue asynchronously.
A CHECK observes the retained outcome and never consumes another prefix.
Poll is a non-consuming query and callers may overlap independent queries.
