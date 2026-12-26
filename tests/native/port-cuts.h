// Test-only extension of the private Glenda libc adapter. Drive the same
// wait port as this thread's last epoll_wait, after its original ACK.
int glenda_port_cuts(int ep) {
  U id = __pthread_self()->g_tid;
  if (!id || id > 64 || !wait_base || !wait_ports[id-1]) return 1;
  U port = wait_ports[id-1], epoch = ((U *)boot)[1];
  U *area = (void *)(wait_base + (id-1)*4096);
  U old = 0;
  for (int round = 0; round < 2; ++round) {
    U seq = next_op();
    U req[8] = {lookup("wait.ready"), epoch, seq, port,
                ((U *)boot)[3], (U)area - heap, 108 | ((U)ep << 32), 1};
    memset(area, 0, 108);
    area[3] = 12UL << 32;
    if (wait_invoke(3, req, 60, 0, 0) || wait_invoke(3, req, 60, 0, 0))
      return 2;
    U query[] = {port, epoch, seq}, stale[] = {port, old};
    if (round && wait_invoke(3, stale, sizeof stale, 0, 0)) return 3;
    req[2] = next_op();
    if (wait_invoke(3, req, 60, 0, 0) != -7 ||
        wait_invoke(7, query, sizeof query, 0, 0) != 2) return 4;
    if (wait_invoke(6, query, sizeof query, 0, 0) ||
        wait_invoke(6, query, sizeof query, 0, 0) ||
        wait_invoke(7, query, sizeof query, 0, 0) != 3) return 5;
    U take[] = {port, epoch, next_op(), 0, 0, 48}, event[8], replay[8];
    if (wait_invoke(1, take, sizeof take, event, sizeof event) ||
        wait_invoke(1, take, sizeof take, replay, sizeof replay) ||
        memcmp(event, replay, sizeof event) || !event[0] || event[0] == old ||
        event[1] != 1 || event[2] != epoch || event[3] != seq || event[4] ||
        event[5] != (2UL | ((U)-13 << 32)) || event[6] || event[7]) return 6;
    old = event[0];
    U ack[] = {port, old};
    if (wait_invoke(3, ack, sizeof ack, 0, 0) ||
        wait_invoke(7, query, sizeof query, 0, 0) != 4) return 7;
  }
  return 0;
}
