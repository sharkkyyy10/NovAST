import 'package:x/y.dart';
int add(int a, int b) {
  return a + b;
}
class Foo extends Bar {
  final int x;
  Foo(this.x);
  int get v => x;
  void run() {
    print(x);
  }
}
enum Color { red }
