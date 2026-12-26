// One open pipe on the authority. Only the two descriptors and this caller's
// continuation survive in user space. The queue itself stays with its owner.
#include <poll.h>
static int pipe_reader, pipe_writer;
static unsigned char pipe_data[8192];

#if defined(GLENDA_TEST_REUSE) && !defined(GLENDA_TEST_PENDING)
static unsigned char pipe_saved[100];
static char file_area[108]; // 8 bytes of musl pushback space.
static FILE *pipe_stream;
#endif

static void pipe_begin(void) {
  int ends[2];
  CHECK(pipe2(ends, O_NONBLOCK | O_CLOEXEC) == 0);
  CHECK(fcntl(ends[0], F_GETFD) == FD_CLOEXEC);
  pipe_reader = dup(ends[0]);
  pipe_writer = dup(ends[1]);
  CHECK(pipe_reader >= 0 && pipe_writer >= 0);
  CHECK(!close(ends[0]) && !close(ends[1]));
  CHECK(fcntl(pipe_reader, F_GETFD) == 0);
  struct pollfd f[3] = {{pipe_reader,POLLIN,0},{pipe_writer,POLLOUT,0},{-1,POLLIN,-1}};
  CHECK(poll(f,3,0)==1 && !f[0].revents && f[1].revents==POLLOUT && !f[2].revents);
  for (size_t i=0; i<sizeof pipe_data; ++i) pipe_data[i]=(i+19)%251;
  CHECK(write(pipe_writer,pipe_data,100)==100);
  CHECK(write(pipe_writer,pipe_data+100,4096)==4096);
  CHECK(write(pipe_writer,pipe_data,4096)==-1 && errno==EAGAIN);
  CHECK(write(pipe_writer,pipe_data,5000)==3996);
  CHECK(poll(f,3,0)==1 && f[0].revents==POLLIN && !f[1].revents);
#if defined(GLENDA_TEST_REUSE) && !defined(GLENDA_TEST_PENDING)
  extern void glenda_arm_stdio(FILE *, unsigned char *);
  pipe_stream = fdopen(dup(pipe_reader), "r");
  CHECK(pipe_stream && !setvbuf(pipe_stream, file_area, _IOFBF, sizeof file_area));
  memset(pipe_saved, 0xa5, sizeof pipe_saved);
  glenda_arm_stdio(pipe_stream, pipe_saved);
#endif
  NOTE("pipe 100+4096+3996 full");
}

static void pipe_finish(void) {
  unsigned char b[8192];
#if defined(GLENDA_TEST_REUSE) && !defined(GLENDA_TEST_PENDING)
  CHECK(!memcmp(pipe_saved, pipe_data, 100) && !fclose(pipe_stream));
  NOTE("fread delivered 1+99");
#else
  CHECK(read(pipe_reader,b,100)==100 && !memcmp(b,pipe_data,100));
#endif
  CHECK(read(pipe_reader,b,sizeof b)==8092);
  CHECK(!memcmp(b,pipe_data+100,4096) && !memcmp(b+4096,pipe_data,3996));
  CHECK(read(pipe_reader,b,1)==-1 && errno==EAGAIN);
  int set=epoll_create1(0);
  CHECK(set>=0);
  add(set,pipe_reader,EPOLLIN);
  CHECK(!take(set,0,pipe_reader));
  CHECK(write(pipe_writer,"after",5)==5 && !close(pipe_writer));
  struct pollfd f={pipe_reader,POLLIN,0};
  CHECK(poll(&f,1,0)==1 && f.revents==(POLLIN|POLLHUP));
  CHECK(take(set,0,pipe_reader)==1);
  CHECK(read(pipe_reader,b,100)==5 && !memcmp(b,"after",5));
  CHECK(read(pipe_reader,b,1)==0 && !close(set) && !close(pipe_reader));
  NOTE("pipe 100+8092 then 5 eof");
}
