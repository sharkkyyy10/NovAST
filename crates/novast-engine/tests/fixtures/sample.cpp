#include "foo.h"
namespace ns {
class Foo : public Bar {
 public:
  int run(int a) {
    return a;
  }
  void decl();
};
int Foo::decl2() { return 1; }
}
template <typename T> T id(T x) { return x; }
struct P { int x; };
