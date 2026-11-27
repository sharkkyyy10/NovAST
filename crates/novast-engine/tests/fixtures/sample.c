#include <stdio.h>
struct P { int x; };
int add(int a, int b);
int add(int a, int b) {
  return a + b;
}
typedef struct { int y; } Q;
