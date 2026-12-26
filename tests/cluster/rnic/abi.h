#pragma once
#include <stdint.h>
#include <stdatomic.h>

#define RNIC_MAGIC UINT64_C(0x3143494e52)
#define RNIC_BYTES 0x200000
#define RNIC_INDEX(peer,lane) (((peer)-1)*2 + (lane))
#define RNIC_CMD(i) (0x1000+(i)*0x1000)
#define RNIC_DATA(i) (0x20000+(i)*0x50000)
#define RNIC_TX 0
#define RNIC_RX 0x10000
#define RNIC_BULK 0x20000
#define RNIC_MAX 0x30000
#define RNIC_NOTICE_V1 UINT64_C(0x31514352)
#define RNIC_NOTICE_OFFSET 0x100
enum rnic_op {
    CONNECT=1, ARM, SEND, RECV, REG_WRITE, REG_READ, DEREG,
    WRITE, READ, CLOSE, REPOST, POST_SEND, POLL_SEND, ARM_NOTICE
};
struct rnic_cmd {
    _Atomic uint64_t submit,done;
    int64_t status;
    uint64_t op,len,off,remote,rkey,local_qp,remote_qp,window,key;
    uint8_t binding[32];
    uint64_t sends,recvs,writes,reads;
};
_Static_assert(sizeof(struct rnic_cmd)==160,"RNIC1");

// Negotiated separately on each QP. RX points at a posted slot in the
// original registered BAR ring. Only the guest writes ack after copying.
struct rnic_notice {
    _Atomic uint64_t rx,ack,tx,error;
    uint64_t slot,len;
};
_Static_assert(sizeof(struct rnic_notice)==48,"RCQ1");
