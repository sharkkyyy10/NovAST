using System;
namespace N {
  public class Foo {
    public int X { get; set; }
    public int Run(int a) {
      return a;
    }
    public int Twice(int a) => a * 2;
  }
  interface IThing { void Do(); }
}
