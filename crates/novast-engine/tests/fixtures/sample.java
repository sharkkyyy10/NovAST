import java.util.List;
public class Foo {
  private int x;
  public Foo(int x) { this.x = x; }
  public int run(List<String> a) {
    return a.size();
  }
}
