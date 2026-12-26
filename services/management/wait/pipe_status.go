package wait

// PipeStatus snapshots endpoint counts and byte capacity without copying data.
// A readiness observation neither selects nor consumes any bytes.
func (q *Channel) PipeStatus() (buffered, free int, readOpen, writeOpen bool) {
	q.mu.Lock()
	defer q.mu.Unlock()
	return len(q.data), q.space(), q.readers != 0, q.writers != 0
}
