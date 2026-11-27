require_relative 'util'
module M
  class Foo < Bar
    def run(a)
      a + 1
    end
    def self.make; new; end
  end
end
