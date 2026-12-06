"""Verify the isolated English-name repair without changing any game table."""
from pathlib import Path
from client_dir import client_dir
from local_client_tables import cipher,rows,english_transformations,shop_tier_items,hidden_from_shop,SELLING_GROUP_COLUMN
from database_manager import SHOP_EXCLUDED_FAMILIES
import struct

root=Path(__file__).resolve().parents[1]
original=(client_dir() / 'Data/Skill_Magic_6.tbl').read_bytes()
patched=english_transformations(original)
assert english_transformations(patched)==patched
header,before=rows(cipher(original))
after_header,after=rows(cipher(patched))
assert header==after_header and len(before)==len(after)
changed=0
for old,new in zip(before,after):
    for index,(a,b) in enumerate(zip(old,new)):
        if a!=b:
            assert index==2 and b==old[1]
            changed+=1
assert changed==46
try:
    english_transformations(original[:-1])
    raise AssertionError('Truncated table accepted.')
except (ValueError,KeyError):
    pass
assert (client_dir() / 'Data/Skill_Magic_6.tbl').read_bytes()==original
print('English transformation tables passed:46 display names, every other raw cell/header unchanged, idempotent cipher round-trip, truncated input rejected, original file unchanged.')

items=(client_dir() / 'Data/item_org_us.tbl').read_bytes()
hidden,count=shop_tier_items(items)
assert count==212 and shop_tier_items(hidden)==(hidden,0)
assert shop_tier_items(items,grades=False,items=False)[1]==80
assert shop_tier_items(items,items=False)[1]==144
header,before=rows(cipher(items))
_,after=rows(cipher(hidden))
for old,new in zip(before,after):
    family=struct.unpack('<I',old[0])[0]//1_000_000
    for index,(a,b) in enumerate(zip(old,new)):
        if a!=b:
            assert index==SELLING_GROUP_COLUMN and hidden_from_shop(old) and b==b'\x00'
assert (client_dir() / 'Data/item_org_us.tbl').read_bytes()==items
print('Shop tier table passed: 80 armour, 64 weapon and 68 sundries items hidden, only the selling-group cell changed, idempotent, original file unchanged.')
