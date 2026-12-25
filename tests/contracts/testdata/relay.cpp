#include "bindings.hpp"
#include <cassert>
#include <cstdio>

using namespace glenda::idl;

int main() {
  Wire w{};
  w.op = 2;
  w.length = 12;
  assert(std::fread(w.data, 1, 12, stdin) == 12);
  GlendaStorageV1M2P0BlockReadRequest read;
  assert(GlendaStorageV1M2P0BlockReadRequest::decode(w, read));
  assert(read.argOffset == 8192 && read.argCount == 4096);
  w.data[63] = 1;
  assert(!GlendaStorageV1M2P0BlockReadRequest::decode(w, read));

  w = Wire{};
  w.op = 1;
  w.length = 20;
  assert(std::fread(w.data, 1, 20, stdin) == 20);
  GlendaFsV1M0P0FileSystemOpenRequest open;
  assert(GlendaFsV1M0P0FileSystemOpenRequest::decode(w, open));
  assert(open.argClientGeneration == 13 && open.argOperationSequence == 29 &&
         open.argSize == 8);
  GlendaStorageV1M2P0BlockInfoSuccess geometry;
  geometry.argResultCapacity = 1ULL << 38;
  geometry.argResultBlockSize = read.argCount;
  assert(geometry.encode(w) && w.length == 12 && !w.value);
  assert(std::fwrite(w.data, 1, 12, stdout) == 12);
}
