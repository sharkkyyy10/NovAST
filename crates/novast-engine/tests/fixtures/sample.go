package main
import "fmt"
type Foo struct { X int }
type Doer interface { Do() }
func (f *Foo) Run(a int) int {
	return a
}
func main() {
	fmt.Println(1)
}
const Pi = 3
