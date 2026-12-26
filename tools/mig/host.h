// Only the host-side MIG generator uses these Darwin IPC wire sizes. Its
// generated sources include the real headers from the selected XNU tree.
#pragma once
#include <stdint.h>
#include <sys/types.h>
#ifndef TRUE
#define TRUE 1
#define FALSE 0
#endif
typedef int boolean_t, kern_return_t;
typedef uint32_t natural_t, mach_port_t, mach_msg_type_name_t;
typedef uint32_t mach_msg_descriptor_type_t, mach_msg_type_number_t;
typedef struct { uint32_t words[6]; } mach_msg_header_t;
typedef struct { uint32_t count; } mach_msg_body_t;
typedef struct { uint8_t fields[8]; } NDR_record_t;
typedef struct { uint32_t words[3]; } mach_msg_port_descriptor_t;
typedef struct { uint32_t words[4]; } mach_msg_ool_descriptor_t;
typedef mach_msg_ool_descriptor_t mach_msg_ool_ports_descriptor_t;
typedef mach_msg_ool_descriptor_t mach_msg_descriptor_t;
#define MACH_MSG_PORT_DESCRIPTOR 0
#define MACH_MSG_OOL_DESCRIPTOR 1
#define MACH_MSG_OOL_PORTS_DESCRIPTOR 2
#define MACH_MSG_TYPE_MOVE_RECEIVE 16
#define MACH_MSG_TYPE_MOVE_SEND 17
#define MACH_MSG_TYPE_MOVE_SEND_ONCE 18
#define MACH_MSG_TYPE_COPY_SEND 19
#define MACH_MSG_TYPE_MAKE_SEND 20
#define MACH_MSG_TYPE_MAKE_SEND_ONCE 21
#define MACH_MSG_TYPE_PORT_NAME 15
#define MACH_MSG_TYPE_PORT_RECEIVE MACH_MSG_TYPE_MOVE_RECEIVE
#define MACH_MSG_TYPE_PORT_SEND MACH_MSG_TYPE_MOVE_SEND
#define MACH_MSG_TYPE_PORT_SEND_ONCE MACH_MSG_TYPE_MOVE_SEND_ONCE
#define MACH_MSG_TYPE_POLYMORPHIC ((mach_msg_type_name_t)-1)
#define MACH_MSG_TYPE_PORT_ANY(t) ((t)>=MACH_MSG_TYPE_MOVE_RECEIVE && (t)<=MACH_MSG_TYPE_MAKE_SEND_ONCE)
