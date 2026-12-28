"""Write the portable V7 pipeline descriptions as a checked Native build input."""
import argparse
import hashlib
from pathlib import Path
import struct
import zlib

SHA256 = "e051e20a5b211433cbe9ab3fce754279aa01c34e8e7f9d62eaccc9a44401e6f1"
SIZE = 62146169
LENGTHS = {8:328, 9:4, 10:44, 11:52, 13:4, 14:4, 15:36, 16:4, 17:8, 21:56}

def require(ok):
    if not ok:
        raise ValueError("Invalid V7 pipeline catalog")

def unpack():
    inflater = zlib.decompressobj(-15)
    data = inflater.decompress(Path(__file__).with_name("v7-starter.deflate").read_bytes(), SIZE+1)
    require(inflater.eof and not inflater.unused_data and len(data) == SIZE)
    require(hashlib.sha256(data).hexdigest() == SHA256 and data[:8] == b"VICPSOS1")
    cursor, count, compute, previous = 8, 0, 0, b""
    while cursor < len(data):
        length, = struct.unpack_from("<I", data, cursor)
        cursor += 4
        record = data[cursor:cursor+length]
        cursor += length
        require(len(record) == length and record > previous)
        previous = record
        count += 1
        n = record[0]
        i = 2 + n*9
        stages = set(record[1:i-1:9])
        require(0 < n == len(stages) and stages <= {0,1,5,7} and i <= length)
        if 5 in stages:
            require(n == 1)
            compute += 1
        while i < length:
            kind, size = struct.unpack_from("<II", record, i)
            i += 8
            part = record[i:i+size]
            i += size
            require(i <= length)
            if kind == 12:
                elements, = struct.unpack_from("<I", part)
                offset = 4
                for _ in range(elements):
                    name, = struct.unpack_from("<I", part, offset)
                    offset += 4 + name + 24
                require(offset == size)
            else:
                require(LENGTHS.get(kind) == size)
                if kind == 8:
                    require(all(part[x:x+3] == bytes(3) for x in range(45,328,40)))
                if kind in {11,21}:
                    require(part[18:20] == bytes(2))
    require(cursor == SIZE and (count,compute) == (103518,2682))
    return data

if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    dest = parser.parse_args().output
    catalog = unpack()
    if dest.exists():
        require(dest.read_bytes() == catalog)
    else:
        with dest.open("xb") as stream:
            stream.write(catalog)
    print("103518 records, 2682 compute,", SHA256)
