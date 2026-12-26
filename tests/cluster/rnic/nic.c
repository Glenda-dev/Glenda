// One namespace and one device per process. Each peer/lane has its own PD,
// CQ pair and RC QP. All payloads use the pages exported to that Glenda VM.
#define _GNU_SOURCE
#include "abi.h"
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <infiniband/verbs.h>
#include <linux/mman.h>
#include <poll.h>
#include <pthread.h>
#include <rdma/rdma_cma.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

struct link {
    unsigned node, peer, lane;
    unsigned char *data, *ring;
    struct rnic_cmd *cmd;
    struct rdma_event_channel *ec;
    struct rdma_cm_id *listener, *id;
    struct ibv_pd *pd;
    struct ibv_cq *txcq, *rxcq;
    struct ibv_mr *local, *window, *rq;
    int connected, armed, consumed, sending, broken, notices;
};
static struct rnic_notice *notice(struct link *l) {
    return (void *)((unsigned char *)l->cmd+RNIC_NOTICE_OFFSET);
}
static int error(const char *where) {
    int e=errno ? errno : EIO;
    fprintf(stderr,"NIC error %s (%d)\n",where,e);
    return -e;
}
static struct sockaddr_in addr(unsigned node, unsigned port) {
    return (struct sockaddr_in){.sin_family=AF_INET,.sin_port=htons(port),
        .sin_addr={htonl(0x0a570100u+node)}};
}
static unsigned service(struct link *l){
    unsigned client=l->node<l->peer?l->node:l->peer;
    return 18000+2*client+l->lane;
}
static int listener(struct link *l) {
    l->ec=rdma_create_event_channel();
    if(!l->ec) return error("CM events");
    if(l->node<l->peer) return 0;
    struct sockaddr_in a=addr(l->node,service(l));
    if(rdma_create_id(l->ec,&l->listener,NULL,RDMA_PS_TCP) ||
       rdma_bind_addr(l->listener,(void*)&a) || rdma_listen(l->listener,1))
        return error("CM listen");
    return 0;
}
static int event(struct link *l,enum rdma_cm_event_type want,int check) {
    struct pollfd fd={.fd=l->ec->fd,.events=POLLIN};
    int n=poll(&fd,1,15000);
    if(n==0)fprintf(stderr,"CM timeout node %u waiting for %s\n",l->node,rdma_event_str(want));
    if(n!=1) return n<0?error("CM poll"):-ETIMEDOUT;
    struct rdma_cm_event *ev;
    if(rdma_get_cm_event(l->ec,&ev)) return error("CM get");
    int status=0;
    if(ev->event!=want || ev->status){
        fprintf(stderr,"NIC CM %u/%u/%u expected %d got %s %d\n",l->node,l->peer,l->lane,
                want,rdma_event_str(ev->event),ev->status);
        status=-ECONNABORTED;
    }else if(want==RDMA_CM_EVENT_CONNECT_REQUEST){
        l->id=ev->id;
    }else if(ev->id!=l->id){status=-EPROTO;}
    if(!status && check){
        const struct rdma_conn_param *p=&ev->param.conn;
        if(p->private_data_len<32 || memcmp(p->private_data,l->cmd->binding,32))
            status=-EACCES;
    }
    rdma_ack_cm_event(ev);
    return status;
}
static unsigned depth(struct link *l) { return l->lane ? 2 : 3; }
static int post_recv(struct link *l, unsigned slot) {
    struct ibv_sge s={.addr=(uintptr_t)(l->ring+slot*65536),.length=65536,.lkey=l->rq->lkey};
    struct ibv_recv_wr w={.wr_id=slot+1,.sg_list=&s,.num_sge=1}, *bad;
    int e=ibv_post_recv(l->id->qp,&w,&bad);
    if(!e) l->consumed=0;
    return -e;
}
static int connect_peer(struct link *l) {
    if(l->id) return -EALREADY;
    int active=l->node<l->peer, e;
    struct sockaddr_in src=addr(l->node,0), dst=addr(l->peer,service(l));
    if(active){
        if(rdma_create_id(l->ec,&l->id,NULL,RDMA_PS_TCP) ||
           rdma_resolve_addr(l->id,(void*)&src,(void*)&dst,5000))
            return error("CM addr");
        if((e=event(l,RDMA_CM_EVENT_ADDR_RESOLVED,0)))return e;
        if(rdma_resolve_route(l->id,5000))return error("CM route");
        if((e=event(l,RDMA_CM_EVENT_ROUTE_RESOLVED,0)))return e;
    }else if((e=event(l,RDMA_CM_EVENT_CONNECT_REQUEST,1)))return e;
    struct rdma_cm_id *id=l->id;
    struct sockaddr_in *actual=(void*)rdma_get_peer_addr(id),*own=(void*)rdma_get_local_addr(id);
    char nic[16];
    snprintf(nic,sizeof(nic),"rxe%u",l->node);
    if(!id->verbs || strcmp(ibv_get_device_name(id->verbs->device),nic) ||
       actual->sin_family!=AF_INET || actual->sin_addr.s_addr!=dst.sin_addr.s_addr ||
       own->sin_addr.s_addr!=src.sin_addr.s_addr ||
       (active?actual:own)->sin_port!=dst.sin_port) return -EACCES;
    l->pd=ibv_alloc_pd(id->verbs);
    l->txcq=ibv_create_cq(id->verbs,8,NULL,NULL,0);
    l->rxcq=ibv_create_cq(id->verbs,8,NULL,NULL,0);
    if(!l->pd||!l->txcq||!l->rxcq)return error("PD/CQ");
    struct ibv_qp_init_attr a={.qp_type=IBV_QPT_RC,.send_cq=l->txcq,.recv_cq=l->rxcq,
        .cap={.max_send_wr=4,.max_recv_wr=4,.max_send_sge=1,.max_recv_sge=1}};
    if(rdma_create_qp(id,l->pd,&a))return error("RC QP");
    l->local=ibv_reg_mr(l->pd,l->data,0x50000,IBV_ACCESS_LOCAL_WRITE);
    if(!l->local)return error("reg local");
    l->rq=ibv_reg_mr(l->pd,l->ring,65536*depth(l),IBV_ACCESS_LOCAL_WRITE);
    if(!l->rq)return error("reg receive ring");
    for(unsigned i=0;i<depth(l);i++)if((e=post_recv(l,i)))return e;
    struct rdma_conn_param p={.private_data=l->cmd->binding,.private_data_len=32,
        .responder_resources=1,.initiator_depth=1,.retry_count=3,.rnr_retry_count=7};
    if(active?rdma_connect(id,&p):rdma_accept(id,&p))return error("CM establish");
    if((e=event(l,RDMA_CM_EVENT_ESTABLISHED,active)))return e;
    struct ibv_qp_attr qa={.min_rnr_timer=1};
    if(ibv_modify_qp(id->qp, &qa, IBV_QP_MIN_RNR_TIMER))return error("min RNR timer");
    if(ibv_query_qp(id->qp,&qa,IBV_QP_STATE|IBV_QP_DEST_QPN,&a))return error("query QP");
    if(qa.qp_state!=IBV_QPS_RTS || !qa.dest_qp_num)return -ENOTCONN;
    l->cmd->local_qp=id->qp->qp_num;
    l->cmd->remote_qp=qa.dest_qp_num;
    l->connected=1;
    printf("QP %u %u %u %u %u\n",l->node,l->peer,l->lane,id->qp->qp_num,qa.dest_qp_num);
    return 0;
}
static void close_peer(struct link *l) {
    if(l->id && l->id->qp){
        if(l->connected)rdma_disconnect(l->id);
        rdma_destroy_qp(l->id);
    }
    if((l->window && ibv_dereg_mr(l->window)) ||
       (l->rq && ibv_dereg_mr(l->rq)) ||
       (l->local && ibv_dereg_mr(l->local)) ||
       (l->txcq && ibv_destroy_cq(l->txcq)) ||
       (l->rxcq && ibv_destroy_cq(l->rxcq)) ||
       (l->pd && ibv_dealloc_pd(l->pd))) _exit(10);
    if(l->id)rdma_destroy_id(l->id);
    if(l->listener)rdma_destroy_id(l->listener);
    rdma_destroy_event_channel(l->ec);
    *l=(struct link){.node=l->node,.peer=l->peer,.lane=l->lane,.data=l->data,.cmd=l->cmd,.ring=l->ring};
    l->cmd->local_qp=l->cmd->remote_qp=l->cmd->window=l->cmd->key=0;
    if(listener(l))_exit(11);
}
static int poll_wc(struct link *l,int rx,int wait){
    struct ibv_wc wc;
    for(int i=0;i<10000;i++){
        int n=ibv_poll_cq(rx?l->rxcq:l->txcq,1,&wc);
        if(n<0) return -EIO;
        if(!n){
            if(!wait)return -EAGAIN;
            usleep(500);
            continue;
        }
        if(wc.status!=IBV_WC_SUCCESS){
            printf("WCERR %u %u %u %s\n",l->node,l->peer,l->lane,ibv_wc_status_str(wc.status));
            return -EIO;
        }
        if(rx){
            if(wc.opcode!=IBV_WC_RECV || !wc.byte_len || wc.byte_len>65536)return -EPROTO;
            if(!wc.wr_id || wc.wr_id>depth(l))return -EPROTO;
            if(l->notices){
                struct rnic_notice *cq=notice(l);
                uint64_t seq=atomic_load_explicit(&cq->rx,memory_order_relaxed);
                if(seq==UINT64_MAX)return -EOVERFLOW;
                cq->slot=wc.wr_id;
                cq->len=wc.byte_len;
                atomic_store_explicit(&cq->rx,seq+1,memory_order_release);
            }else{
                memcpy(l->data+RNIC_RX,l->ring+(wc.wr_id-1)*65536,wc.byte_len);
                l->cmd->len=wc.byte_len;
            }
            l->cmd->recvs++;
            l->consumed=wc.wr_id;
        }else if(wc.opcode==IBV_WC_SEND){
            l->cmd->sends++;l->sending=0;
            if(l->notices){
                if(wc.wr_id!=POST_SEND)return -EPROTO;
                atomic_fetch_add_explicit(&notice(l)->tx,1,memory_order_release);
            }
        }
        else if(wc.opcode==IBV_WC_RDMA_WRITE)l->cmd->writes++;
        else if(wc.opcode==IBV_WC_RDMA_READ)l->cmd->reads++;
        else return -EPROTO;
        return 0;
    }
    return -ETIMEDOUT;
}
static int execute(struct link *l){
    struct rnic_cmd *q=l->cmd;
    uint64_t op=q->op,len=q->len,off=q->off;
    if(op==CLOSE){close_peer(l);return 0;}
    if(l->broken)return -ENOTCONN;
    if(op==CONNECT){
        int e=connect_peer(l);
        memset(q->binding,0,32);
        if(e && e!=-EALREADY)l->broken=1;
        return e;
    }
    if(!l->connected)return -ENOTCONN;
    struct pollfd fd={.fd=l->ec->fd,.events=POLLIN};
    if(poll(&fd,1,0)!=0){l->broken=1;return -ECONNRESET;}
    if(op==ARM || op==ARM_NOTICE){
        if(l->armed)return -EALREADY;
        l->notices=op==ARM_NOTICE;
        if(l->notices)memset(notice(l),0,sizeof(struct rnic_notice));
        l->armed=1;
        return 0;
    }
    if(!l->armed)return -EACCES;
    if(l->notices && (op==RECV || op==REPOST || op==POLL_SEND || op==SEND))return -EPROTO;
    if(op==RECV)return l->consumed?-EBUSY:poll_wc(l,1,0);
    if(op==REPOST)return l->consumed?post_recv(l,l->consumed-1):-EINVAL;
    if(op==POLL_SEND)return l->sending?poll_wc(l,0,0):-EINVAL;
    if(l->sending)return -EBUSY;
    if(op==DEREG){
        if(!l->window)return -ENOENT;
        if(ibv_dereg_mr(l->window))return -EIO;
        l->window=NULL;q->window=q->key=0;return 0;
    }
    if(!len)return -EINVAL;
    int frame=op==SEND||op==POST_SEND;
    if(frame){if(len>65536)return -EMSGSIZE;}
    else if(len>RNIC_MAX || off>RNIC_MAX-len)return -ERANGE;
    void *ptr=l->data+(frame?0:RNIC_BULK+off);
    if(op==REG_WRITE||op==REG_READ){
        if(l->window)return -EBUSY;
        int access=op==REG_WRITE?IBV_ACCESS_REMOTE_WRITE|IBV_ACCESS_LOCAL_WRITE:IBV_ACCESS_REMOTE_READ;
        l->window=ibv_reg_mr(l->pd,ptr,len,access);
        if(!l->window)return error("reg window");
        q->window=(uintptr_t)ptr;q->key=l->window->rkey;
        return 0;
    }
    if(!frame && op!=WRITE && op!=READ)return -EINVAL;
    if(!frame && (l->window || q->rkey>UINT32_MAX || q->remote>UINT64_MAX-len))return -EINVAL;
    struct ibv_sge s={.addr=(uintptr_t)ptr,.length=len,.lkey=l->local->lkey};
    struct ibv_send_wr w={.wr_id=op,.sg_list=&s,.num_sge=1,.send_flags=IBV_SEND_SIGNALED,
        .opcode=frame?IBV_WR_SEND:(op==WRITE?IBV_WR_RDMA_WRITE:IBV_WR_RDMA_READ)},*bad;
    if(!frame){w.wr.rdma.remote_addr=q->remote;w.wr.rdma.rkey=q->rkey;}
    int e=ibv_post_send(l->id->qp,&w,&bad);
    if(e)return -e;
    if(op==POST_SEND){l->sending=1;return 0;}
    return poll_wc(l,0,1);
}

// RX and TX have independent completion queues. A posted receive remains
// owned by the guest until it acknowledges this exact sequence number.
static int progress(struct link *l){
    struct rnic_notice *cq=notice(l);
    if(l->sending){
        int e=poll_wc(l,0,0);
        if(e && e!=-EAGAIN)return e;
    }
    if(l->consumed){
        uint64_t rx=atomic_load_explicit(&cq->rx,memory_order_relaxed);
        uint64_t ack=atomic_load_explicit(&cq->ack,memory_order_acquire);
        if(ack!=rx)return ack==rx-1?0:-EPROTO;
        int e=post_recv(l,l->consumed-1);
        if(e)return e;
    }
    int e=poll_wc(l,1,0);
    return e==-EAGAIN?0:e;
}

static void *serve(void *arg){
    struct link *l=arg;
    struct rnic_cmd *q=l->cmd;
    uint64_t last=0;
    unsigned idle=0;
    for(;;){
        if(l->notices && !l->broken){
            int e=progress(l);
            if(!e && (++idle&31)==0){
                struct pollfd fd={.fd=l->ec->fd,.events=POLLIN};
                if(poll(&fd,1,0)!=0)e=-ECONNRESET;
            }
            if(e){
                l->broken=1;
                atomic_store_explicit(&notice(l)->error,(uint64_t)(-e),memory_order_release);
            }
        }
        uint64_t seq=atomic_load_explicit(&q->submit,memory_order_acquire);
        if(seq==last){usleep(l->notices && !l->broken?80:250);continue;}
        int e=seq==last+1?execute(l):-EPROTO;
        if(e==-EIO || e==-ETIMEDOUT || e==-EPROTO)l->broken=1;
        q->status=e;
        last=seq;
        atomic_store_explicit(&q->done,last,memory_order_release);
    }
    return NULL;
}
int main(int argc,char **argv){
    setvbuf(stdout,NULL,_IONBF,0);
    unsigned n=argc==2?atoi(argv[1]):0;
    if(n<1 || n>3)return 1;
    unsigned char *bar=mmap(NULL,RNIC_BYTES,PROT_READ|PROT_WRITE,
        MAP_PRIVATE|MAP_ANONYMOUS|MAP_HUGETLB|MAP_HUGE_2MB,-1,0);
    if(bar==MAP_FAILED || mlock(bar,RNIC_BYTES))return error("hugetlb/mlock");
    memset(bar,0,RNIC_BYTES);
    int fd=open("/proc/self/pagemap",O_RDONLY);
    uint64_t pa=0;
    for(unsigned i=0;i<RNIC_BYTES;i+=4096){
        uint64_t p=0;
        if(pread(fd,&p,8,((uintptr_t)bar+i)/4096*8)!=8 || !(p>>63))return error("pagemap");
        uint64_t address=(p&((1ULL<<55)-1))*4096;
        if(!i)pa=address;
        if(!pa || pa%RNIC_BYTES || address!=pa+i)return error("noncontiguous");
    }
    close(fd);
    struct link links[6]={0};
    // No loopback QP exists. Its two 320 KiB slots supply separate,
    // local-write-only RX rings, all inside the exported RNIC BAR.
    unsigned char *ring=bar+RNIC_DATA(RNIC_INDEX(n,0));
    for(unsigned i=0;i<6;i++){
        if(i/2+1==n)continue;
        struct link *l=&links[i];
        *l=(struct link){.node=n,.peer=i/2+1,.lane=i%2,.cmd=(void*)(bar+RNIC_CMD(i)),.data=bar+RNIC_DATA(i)};
        l->ring=ring;
        ring+=65536*depth(l);
        if(ring>bar+RNIC_DATA(RNIC_INDEX(n,0)+2))return 5;
        if(listener(l))return 3;
        pthread_t t;
        if(pthread_create(&t,NULL,serve,l))return 4;
    }
    uint64_t *head=(void*)bar;
    head[1]=n;head[2]=RNIC_BYTES;head[3]=RNIC_NOTICE_V1;
    atomic_store_explicit((_Atomic uint64_t*)head,RNIC_MAGIC,memory_order_release);
    printf("RNIC %u offset=%llu bytes=2097152\n",n,(unsigned long long)pa);
    for(;;)pause();
}
