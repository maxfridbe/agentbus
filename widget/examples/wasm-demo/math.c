// Minimal standalone WASM example: numeric exports and caller-owned scratch memory.
static unsigned char scratch[256];
int add(int a, int b) { return a + b; }
unsigned buffer(void) { return (unsigned)scratch; }
