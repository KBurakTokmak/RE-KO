"""Isolated-copy table edits (English transformation names, owner shop tier cap); original tables stay intact."""
import hashlib
import json
from pathlib import Path
import struct

ROOT=Path(__file__).resolve().parents[1]
LOCAL=ROOT / '.local/client-1453'


def cipher(data, encrypt=False):
    key=0x0816
    result=bytearray()
    for value in data:
        encoded=value ^ (key >> 8)
        result.append(encoded)
        key=((key + (encoded if encrypt else value))*0x6081+0x1608)&0xffff
    return bytes(result)


def rows(data):
    count=struct.unpack_from('<I',data)[0]
    if count>100: raise ValueError('Invalid table width.')
    types=struct.unpack_from('<'+'I'*count,data,4)
    cursor=4+4*count
    size=struct.unpack_from('<I',data,cursor)[0];cursor+=4
    if size>100000:raise ValueError('Invalid table length.')
    header=data[:cursor]
    parsed=[]
    for _ in range(size):
        row=[]
        for kind in types:
            start=cursor
            if kind==7:
                length=struct.unpack_from('<I',data,cursor)[0];cursor+=4+length
            else:
                cursor+={1:1,2:1,3:2,4:2,5:4,6:4,8:4,9:8,10:8,11:8}[kind]
            if cursor>len(data):raise ValueError('Truncated table.')
            row.append(data[start:cursor])
        parsed.append(row)
    if cursor!=len(data):raise ValueError('Unexpected table trailer.')
    return header,parsed


def english_transformations(encrypted):
    plain=cipher(encrypted)
    header,original=rows(plain)
    changed=0
    result=[]
    for before in original:
        row=list(before)
        if struct.unpack('<I',row[0])[0]//1000==472:
            name=row[1][4:]
            if not name or any(b<32 or b>126 for b in name):raise ValueError('Original English form name is invalid.')
            row[2]=row[1]
            changed+=1
        result.append(row)
    if changed!=46:raise ValueError('Expected46 original scroll forms.')
    patched=header+b''.join(cell for row in result for cell in row)
    parsed_header,verified=rows(patched)
    assert parsed_header==header
    for before,after in zip(original,verified):
        for column,(old,new) in enumerate(zip(before,after)):
            if old!=new:
                assert column==2 and struct.unpack('<I',before[0])[0]//1000==472
                assert new==before[1]
    output=cipher(patched,encrypt=True)
    assert cipher(output)==patched
    return output


ARMOUR_SHOP_GROUP=202
SELLING_GROUP_COLUMN=35


GRADE_COLUMN=36


def hidden_from_shop(row,grades=True,items=True):
    """True when the server refuses this NPC shop item (migrations 028, 030 and 032)."""
    from database_manager import SHOP_EXCLUDED_FAMILIES,SHOP_MAX_GRADES,SHOP_EXCLUDED_ITEMS
    group=row[SELLING_GROUP_COLUMN][0]
    item=struct.unpack('<I',row[0])[0]
    if item//1_000_000 in SHOP_EXCLUDED_FAMILIES and group==ARMOUR_SHOP_GROUP:return True
    if items and group and item in SHOP_EXCLUDED_ITEMS:return True
    return grades and group in SHOP_MAX_GRADES and row[GRADE_COLUMN][0]>SHOP_MAX_GRADES[group]


def shop_tier_items(encrypted,grades=True,items=True):
    """Owner rules: NPC shops stop listing the items the server refuses (see migrations 028, 030 and 032).
    grades=False/items=False reproduce earlier tables so an older local copy can be upgraded."""
    plain=cipher(encrypted)
    header,original=rows(plain)
    for column in (SELLING_GROUP_COLUMN,GRADE_COLUMN):
        if struct.unpack_from('<I',header,4+4*column)[0]!=2:raise ValueError('Unexpected item table column.')
    result=[]
    for before in original:
        row=list(before)
        if hidden_from_shop(row,grades,items):
            row[SELLING_GROUP_COLUMN]=b'\x00'
        result.append(row)
    patched=header+b''.join(cell for row in result for cell in row)
    parsed_header,verified=rows(patched)
    assert parsed_header==header
    changed=0
    for before,after in zip(original,verified):
        for column,(old,new) in enumerate(zip(before,after)):
            if old!=new:
                assert column==SELLING_GROUP_COLUMN and new==b'\x00' and hidden_from_shop(before,grades,items)
                changed+=1
    output=cipher(patched,encrypt=True)
    assert cipher(output)==patched
    return output,changed


def install(name,transform,backup_name,earlier=()):
    """Writes the transformed table into the isolated copy; refuses to overwrite other local edits."""
    from client_dir import client_dir
    destination=LOCAL / 'Data' / name
    source=client_dir() / 'Data' / name
    original=source.read_bytes()
    expected=transform(original)
    current=destination.read_bytes()
    if current not in (original,expected,*(old(original) for old in earlier)):raise ValueError(f'Local {name} was customized; refusing overwrite.')
    if current!=expected:
        backup=ROOT / 'logs' / backup_name
        if backup.exists() and backup.read_bytes()!=original:raise ValueError(f'Unexpected existing {name} backup.')
        backup.write_bytes(original)
        temporary=destination.with_suffix('.reko-tmp')
        if temporary.exists():raise ValueError('Pending local table update exists; review it first.')
        temporary.write_bytes(expected)
        temporary.replace(destination)
    assert source.read_bytes()==original
    assert destination.read_bytes()==expected
    return original,expected


def prepare():
    if not (LOCAL / '.reko-local-client.json').is_file():raise ValueError('Prepare the isolated client first.')
    original,expected=install('Skill_Magic_6.tbl',english_transformations,'client-transformation-names-original.tbl')
    receipt={'source_sha256':hashlib.sha256(original).hexdigest(),'local_sha256':hashlib.sha256(expected).hexdigest(),'english_forms':46,'changed_column':2}
    (ROOT / 'logs/client-transformation-names.json').write_text(json.dumps(receipt,indent=2))
    original,expected=install('item_org_us.tbl',lambda data:shop_tier_items(data)[0],'client-item-org-original.tbl',
                              earlier=(lambda data:shop_tier_items(data,grades=False,items=False)[0],
                                     lambda data:shop_tier_items(data,items=False)[0]))
    hidden=shop_tier_items(original)[1]
    receipt['shop_tier']={'source_sha256':hashlib.sha256(original).hexdigest(),'local_sha256':hashlib.sha256(expected).hexdigest(),'hidden_items':hidden,'changed_column':SELLING_GROUP_COLUMN}
    (ROOT / 'logs/client-shop-tier.json').write_text(json.dumps(receipt['shop_tier'],indent=2))
    return receipt


if __name__=='__main__':
    print(json.dumps(prepare()))
