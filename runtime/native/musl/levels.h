// Purely local vectors remain with the local wait service. A mixed vector
// needs a signed logical binding for every low descriptor.
struct levels {
  U destination[3], ns;
  unsigned count, input, output;
  int timed;
};

static int level_timeout(struct levels *l, const void *ptr, int micros) {
  if (!ptr)
    return 1;
  U ts[2];
  memcpy(ts, ptr, sizeof ts);
  U scale = micros ? 1000 : 1;
  if (ts[0] > 9223372035UL || ts[1] >= 1000000000UL / scale)
    return 0;
  l->timed = 1;
  l->ns = ts[0] * 1000000000UL + ts[1] * scale;
  return l->ns != 0;
}

static int level_encode(struct levels *l, unsigned method, const char *a, U n,
                        U *area) {
  char *image = (char *)area + 96;
  int active = 0;
  if (method == 2 && n == 44) {
    U count = field64(a + 8);
    if (!count || count > 128 || field64(a + 24))
      return 0;
    int form = field32(a + 40);
    if (form == 1) {
      if (!level_timeout(l, (const void *)field64(a + 16), 0))
        return 0;
    } else if (!form) {
      int ms = field32(a + 16);
      if (!ms)
        return 0;
      l->timed = ms > 0;
      l->ns = l->timed ? (U)ms * 1000000UL : 0;
    } else
      return 0;
    l->count = count;
    l->input = count * 8;
    l->output = count * 2;
    l->destination[0] = field64(a);
    if (!l->destination[0])
      return 0;
    memmove(image, (const void *)l->destination[0], l->input);
    for (U i = 0; i < count; i++) {
      int fd = field32(image + 8 * i);
      memset(image + 8 * i + 6, 0, 2);
      if (fd < 0)
        continue;
      if (fd >= 192)
        return 0;
      active |= fd >= 128;
    }
  } else if (method == 3 && n == 48) {
    U count = field32(a);
    int form = field32(a + 44);
    const char *pair = (const void *)field64(a + 36);
    if (count <= 128 || count > 1024 || (form != 0 && form != 1) ||
        (pair && (!form || field64(pair))) ||
        !level_timeout(l, (const void *)field64(a + 28), !form))
      return 0;
    U width = (count + 7) / 8;
    l->count = count;
    l->output = 3 * width;
    l->input = 8 + l->output;
    memset(image, 0, l->input);
    for (int i = 0; i < 3; i++) {
      l->destination[i] = field64(a + 4 + 8 * i);
      if (!l->destination[i])
        continue;
      image[0] |= 1 << i;
      unsigned char *set = (void *)(image + 8 + i * width);
      memcpy(set, (const void *)l->destination[i], width);
      if (count % 8)
        set[width - 1] &= (1 << (count % 8)) - 1;
      for (U fd = 0; fd < count; fd++) {
        if (!(set[fd / 8] & (1 << (fd % 8))))
          continue;
        if (fd >= 192)
          return 0;
        active |= fd >= 128;
      }
    }
  }
  return active;
}

static void level_deliver(struct levels *l, unsigned method, U *area) {
  const char *output = (const char *)area + 96 + l->input;
  if (method == 2) {
    char *dst = (char *)l->destination[0];
    for (U i = 0; i < l->count; i++)
      memcpy(dst + 8 * i + 6, output + 2 * i, 2);
  } else {
    U width = l->output / 3;
    U size = (l->count + 63) / 64 * 8;
    for (int i = 0; i < 3; i++) {
      if (!l->destination[i])
        continue;
      char *dst = (char *)l->destination[i];
      memcpy(dst, output + width * i, width);
      memset(dst + width, 0, size - width);
    }
  }
}
