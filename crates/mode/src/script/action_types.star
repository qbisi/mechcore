# Pure descriptors. The host checks and snapshots the entire tree at registration.
string = {"kind":"string"}
boolean = {"kind":"boolean"}

def integer(min = None):
    return {"kind":"integer"} if min == None else {"kind":"integer","min":min}

def record(fields):
    return {"kind":"record","fields":fields}

def list_of(item):
    return {"kind":"list","item":item}

def one_of(fields):
    return {"kind":"one_of","fields":fields}

def _absent():
    pass

def optional(item, default = _absent):
    result = {"kind":"optional","item":item}
    if default == None:
        fail("None is not an operand default")
    if default != _absent:
        result["default"] = default
    return result

def consecutive_move(unit = "index", position = "position"):
    return {"kind":"consecutive_move","unit":unit,"position":position}

index = integer(min = 0)
position = record({"x":integer(),"y":integer()})
