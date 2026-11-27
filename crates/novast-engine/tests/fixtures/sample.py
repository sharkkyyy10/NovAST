import os
from .util import thing

LIMIT = 10

@decorator
class Foo(Base):
    """Doc."""
    def bar(self):
        x = thing()
        return x

    def baz(self):
        return backend

def top(a, b):
    return Foo().bar()
