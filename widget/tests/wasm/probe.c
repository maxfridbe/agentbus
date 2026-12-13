/* clang-19 --target=wasm32 -nostdlib -O1 -Wl,--no-entry -Wl,--export-all probe.c -o probe.wasm */
int add(int a,int b){return a+b;}
long long identity(long long value){return value;}
void spin(void){for(;;){__asm__ volatile("");}}
