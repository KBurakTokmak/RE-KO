// Isolated Win32 ABI test: no game files or process injection.
#include <windows.h>
#include <cstdio>
#include <cstdint>
#include <string>
#include <iostream>
#include <cstring>
#include <cassert>
#include <cstdlib>
struct Object { void** table; char pad[0x88-4]; RECT rect; char tail[0xa8-0x98]; unsigned char visible; };
struct Item { char pad[0x38]; uint32_t base, ext, count, durability; };
static int builds=0, renders=0;
static int slash_calls=0, ordinary_calls=0;
__declspec(naked) void slash() { __asm inc slash_calls __asm ret }
__declspec(naked) void ordinary() { __asm inc ordinary_calls __asm ret }
void command(void* entry,const char* text) {
    struct String { uint32_t allocator;const char* text;uint32_t length,capacity; };
    String value{0,text,uint32_t(std::strlen(text)),uint32_t(std::strlen(text))};
    __asm mov eax,text
    __asm lea esi,value
    __asm mov edx,entry
    __asm call edx
}
void __fastcall position(Object* o,void*,int x,int y) {
    int width=o->rect.right-o->rect.left,height=o->rect.bottom-o->rect.top;
    o->rect={x,y,x+width,y+height};
}
void __fastcall render(Object*,void*) { ++renders; }
void __fastcall show(Object* o,void*,uint32_t visible) { o->visible=static_cast<unsigned char>(visible); }
void __fastcall original(Object* o,void*,uint32_t,uint32_t,Item*,uint32_t,uint32_t,uint32_t) {
    ++builds; ++renders; o->visible=1; o->rect={0,0,200,300};
}

// Text metrics cache: a fake native 0043CB30 counts calls and mirrors its failure rules.
struct VcString { uint32_t allocator; const char* chars; uint32_t length, capacity; };
static unsigned native_calls=0, lock_violations=0;
static bool check_lock_free=false, force_fail=false, hold_during_native=false;
static uint32_t* lock_word=nullptr;
static struct { void* device; VcString* text; int length; VcString* name; uint32_t a, b; SIZE* out; } last;
static void expected_size(const VcString* text,int length,const VcString* name,uint32_t a,uint32_t b,SIZE* out) {
    uint32_t sum=a*3+b;
    for(int i=0;i<length;++i) sum+=static_cast<unsigned char>(text->chars[i]);
    for(uint32_t i=0;i<name->length;++i) sum+=static_cast<unsigned char>(name->chars[i])*(i+1);
    out->cx=LONG(sum);out->cy=LONG(10+a+name->length);
}
extern "C" uint32_t __cdecl native_fake(void* device,VcString* text,int length,VcString* name,uint32_t a,uint32_t b,SIZE* out) {
    ++native_calls;last={device,text,length,name,a,b,out};
    if(check_lock_free && *lock_word!=0) ++lock_violations;
    if(hold_during_native) *lock_word=1;
    if(force_fail||!out||!name||!name->chars||!text||!text->chars||length<=0||uint32_t(length)>text->length) return 0x12345600;
    expected_size(text,length,name,a,b,out);
    return 0x12345601;
}
static void* stub_entry;
static uint32_t saved_esp,saved_ebp,after_esp,after_ebp,after_ebx,after_esi,after_edi,after_flags,call_result;
static uint32_t call_args[7];
#pragma warning(push)
#pragma warning(disable:4731)
// Calls the stub with seven cdecl stack arguments, sentinel callee-saved registers and a stack check.
static uint32_t call_stub() {
    __asm {
        mov saved_esp,esp
        mov saved_ebp,ebp
        push dword ptr [call_args+24]
        push dword ptr [call_args+20]
        push dword ptr [call_args+16]
        push dword ptr [call_args+12]
        push dword ptr [call_args+8]
        push dword ptr [call_args+4]
        push dword ptr [call_args]
        mov ebx,0xB1B1B1B1
        mov esi,0xC2C2C2C2
        mov edi,0xD3D3D3D3
        mov ebp,0xE4E4E4E4
        cld
        call dword ptr [stub_entry]
        mov call_result,eax
        mov after_ebx,ebx
        mov after_esi,esi
        mov after_edi,edi
        mov after_ebp,ebp
        mov after_esp,esp
        mov ebp,saved_ebp
        pushfd
        pop eax
        mov after_flags,eax
        add esp,0x1c
        mov eax,saved_esp
        cmp esp,eax
        je ok
        mov esp,eax
        mov after_esp,0
    ok:
    }
    if(after_ebx!=0xB1B1B1B1||after_esi!=0xC2C2C2C2||after_edi!=0xD3D3D3D3||after_ebp!=0xE4E4E4E4) std::abort();
    if(after_esp==0||(after_flags&0x400)) std::abort();
    return call_result;
}
#pragma warning(pop)
struct Request { void* device; VcString* text; int length; VcString* name; uint32_t a, b; SIZE* out; };
static uint32_t measure(const Request& r) {
    call_args[0]=uint32_t(uintptr_t(r.device));call_args[1]=uint32_t(uintptr_t(r.text));call_args[2]=uint32_t(r.length);
    call_args[3]=uint32_t(uintptr_t(r.name));call_args[4]=r.a;call_args[5]=r.b;call_args[6]=uint32_t(uintptr_t(r.out));
    return call_stub();
}
static VcString make_string(const char* text) {
    uint32_t length=uint32_t(std::strlen(text));
    return VcString{0,text,length,length};
}
#define CHECK(cond) do { if(!(cond)) { std::printf("FAIL line %d: %s\n",__LINE__,#cond); return 1; } } while(0)
static int test_text_metrics(unsigned char* data) {
    lock_word=reinterpret_cast<uint32_t*>(data+8);
    uint32_t* hits=reinterpret_cast<uint32_t*>(data);uint32_t* misses=hits+1;
    int device_object=0;void* device=&device_object;
    VcString arial=make_string("Arial"),black=make_string("Arial Black"),arian=make_string("Arian");
    VcString ch_a=make_string("a"),ch_b=make_string("b");
    SIZE size{};
    auto sized=[&](VcString* text,VcString* name,uint32_t a,uint32_t b,int length=1) {
        SIZE expected{};expected_size(text,length,name,a,b,&expected);return expected;
    };
    // 100 measurements of one character: one native call, identical SIZE.
    check_lock_free=true;
    for(int i=0;i<100;++i) {
        size={-1,-1};
        uint32_t r=measure({device,&ch_a,1,&arial,1,2,&size});
        SIZE e=sized(&ch_a,&arial,1,2);
        CHECK((r&0xff)==1 && size.cx==e.cx && size.cy==e.cy);
    }
    CHECK(native_calls==1 && *hits==99 && *misses==1 && lock_violations==0 && *lock_word==0);
    // Character, A, B, name (prefix of another, equal and differing lengths) are separate keys.
    struct Case { VcString* text; VcString* name; uint32_t a, b; };
    Case cases[]={{&ch_b,&arial,1,2},{&ch_a,&arial,2,2},{&ch_a,&arial,1,3},{&ch_a,&black,1,2},{&ch_a,&arian,1,2}};
    unsigned expected_calls=1;
    for(int pass=0;pass<3;++pass) for(auto& c:cases) {
        size={-1,-1};
        uint32_t r=measure({device,c.text,1,c.name,c.a,c.b,&size});
        SIZE e=sized(c.text,c.name,c.a,c.b);
        CHECK((r&0xff)==1 && size.cx==e.cx && size.cy==e.cy);
        if(pass==0) ++expected_calls;
        CHECK(native_calls==expected_calls);
    }
    // Original text still cached per font after all of the above.
    size={-1,-1};measure({device,&ch_a,1,&arial,1,2,&size});
    CHECK(native_calls==expected_calls && size.cx==sized(&ch_a,&arial,1,2).cx);
    // Cases that must reach native every time with untouched arguments.
    char high[2]={static_cast<char>(0x80u),0},zero[2]={0,0},high2[2]={static_cast<char>(0xe9u),0};
    VcString v_high=make_string(high),v_high2=make_string(high2),v_two=make_string("ab"),v_null_chars{0,nullptr,1,1};
    VcString v_zero{0,zero,1,1},v_empty=make_string("");
    VcString v_name32=make_string("0123456789012345678901234567890X"),v_name0=make_string("");
    VcString v_name31=make_string("0123456789012345678901234567890"),v_name_null{0,nullptr,5,5};
    SIZE out{};
    Request natives[]={
        {device,&v_high,1,&arial,1,2,&out},{device,&v_high2,1,&arial,1,2,&out},{device,&v_zero,1,&arial,1,2,&out},
        {device,&v_two,2,&arial,1,2,&out},{device,&ch_a,2,&arial,1,2,&out},{device,&ch_a,0,&arial,1,2,&out},
        {device,&ch_a,1,&arial,1,2,nullptr},{device,nullptr,1,&arial,1,2,&out},{nullptr,&ch_a,1,&arial,1,2,&out},
        {device,&v_null_chars,1,&arial,1,2,&out},{device,&v_empty,1,&arial,1,2,&out},
        {device,&ch_a,1,&v_name32,1,2,&out},{device,&ch_a,1,&v_name0,1,2,&out},{device,&ch_a,1,nullptr,1,2,&out},
        {device,&ch_a,1,&v_name_null,1,2,&out}};
    for(auto& r:natives) {
        for(int again=0;again<2;++again) {
            unsigned before=native_calls;
            // The stub must not inspect a name that native would reject, so only check the call itself.
            measure(r);
            CHECK(native_calls==before+1);
            CHECK(last.device==r.device && last.text==r.text && last.length==r.length && last.name==r.name
                  && last.a==r.a && last.b==r.b && last.out==r.out);
        }
    }
    // 31-byte name is cacheable; 32 bytes are not.
    unsigned before=native_calls;
    for(int i=0;i<3;++i) measure({device,&ch_a,1,&v_name31,1,2,&size});
    CHECK(native_calls==before+1);
    // Failure is never cached.
    VcString fail=make_string("Fail");
    force_fail=true;
    before=native_calls;
    for(int i=0;i<2;++i) {size={-7,-7};CHECK((measure({device,&ch_a,1,&fail,1,2,&size})&0xff)==0 && size.cx==-7);}
    CHECK(native_calls==before+2);
    force_fail=false;
    CHECK((measure({device,&ch_a,1,&fail,1,2,&size})&0xff)==1);
    CHECK(native_calls==before+3);
    measure({device,&ch_a,1,&fail,1,2,&size});
    CHECK(native_calls==before+3 && size.cx==sized(&ch_a,&fail,1,2).cx);
    // Eight slots hold: Arial(1,2) Arial(2,2) Arial(1,3) Black Arian name31 Fail = 7; add one more, then a ninth.
    VcString eighth=make_string("Eighth"),ninth=make_string("Ninth");
    measure({device,&ch_a,1,&eighth,1,2,&size});
    before=native_calls;
    for(int i=0;i<3;++i) {
        size={-1,-1};
        uint32_t r=measure({device,&ch_a,1,&ninth,1,2,&size});
        CHECK((r&0xff)==1 && size.cx==sized(&ch_a,&ninth,1,2).cx && size.cy==sized(&ch_a,&ninth,1,2).cy);
    }
    CHECK(native_calls==before+3);
    before=native_calls;
    measure({device,&ch_a,1,&eighth,1,2,&size});measure({device,&ch_a,1,&arial,1,2,&size});
    CHECK(native_calls==before);
    // Lock held elsewhere: native answers, nothing is read from or stored in the cache.
    VcString z=make_string("z");
    check_lock_free=false;*lock_word=1;
    before=native_calls;
    for(int i=0;i<3;++i) {
        size={-1,-1};
        measure({device,&z,1,&arial,1,2,&size});
        CHECK(size.cx==sized(&z,&arial,1,2).cx && *lock_word==1);
        measure({device,&ch_a,1,&arial,1,2,&size});
    }
    CHECK(native_calls==before+6);
    *lock_word=0;
    before=native_calls;
    measure({device,&z,1,&arial,1,2,&size});
    CHECK(native_calls==before+1);
    measure({device,&z,1,&arial,1,2,&size});
    CHECK(native_calls==before+1);
    // Lock taken by another thread while native runs: the result is correct, but not stored.
    VcString y=make_string("y");
    hold_during_native=true;
    before=native_calls;
    size={-1,-1};
    CHECK((measure({device,&y,1,&arial,1,2,&size})&0xff)==1 && size.cx==sized(&y,&arial,1,2).cx);
    hold_during_native=false;
    CHECK(*lock_word==1);
    *lock_word=0;
    measure({device,&y,1,&arial,1,2,&size});
    CHECK(native_calls==before+2);
    measure({device,&y,1,&arial,1,2,&size});
    CHECK(native_calls==before+2 && lock_violations==0 && *lock_word==0);
    return 0;
}
int main() {
    auto data=static_cast<unsigned char*>(VirtualAlloc(nullptr,8192,MEM_COMMIT|MEM_RESERVE,PAGE_EXECUTE_READWRITE));
    if(!data) return 2;
    unsigned char player[0x930]{};void* player_pointer=player;int viewport[2]={1024,768};
    std::printf("%u %u %u %u %u\n",unsigned(uintptr_t(data+4096)),unsigned(uintptr_t(data)),unsigned(uintptr_t(&original)),unsigned(uintptr_t(&player_pointer)),unsigned(uintptr_t(viewport)));
    std::fflush(stdout);
    std::string hex; std::getline(std::cin,hex);
    if(hex.size()>8192 || hex.size()%2) return 3;
    for(size_t i=0;i<hex.size();i+=2) data[4096+i/2]=static_cast<unsigned char>(std::stoul(hex.substr(i,2),nullptr,16));
    FlushInstructionCache(GetCurrentProcess(),data+4096,hex.size()/2);
    void* table[28]{};table[27]=reinterpret_cast<void*>(&render);table[17]=reinterpret_cast<void*>(&show);
    Object o{};o.table=table;table[9]=reinterpret_cast<void*>(&position);
    Item item{};item.base=111210000;item.ext=7;item.count=1;item.durability=10000;
    using Display=void(__thiscall*)(Object*,uint32_t,uint32_t,Item*,uint32_t,uint32_t,uint32_t);
    auto display=reinterpret_cast<Display>(data+4096);
    for(int i=0;i<100;++i) {o.visible=0;display(&o,100,200,&item,0,1,0);assert(o.visible==1);}
    assert(renders==100 && builds==1);
    ++item.durability;display(&o,100,200,&item,0,1,0);assert(builds==2);
    ++item.count;display(&o,100,200,&item,0,1,0);assert(builds==3);
    ++item.ext;display(&o,100,200,&item,0,1,0);assert(builds==4);
    for(unsigned x=101;x<700;++x) {o.visible=0;display(&o,x,500,&item,0,1,0);}
    assert(builds==4 && o.rect.left==727 && o.rect.top==202);
    display(&o,1000,760,&item,0,1,0);assert(builds==4 && o.rect.left==802 && o.rect.top==462);
    display(&o,10,10,&item,0,1,0);assert(builds==4 && o.rect.left==38 && o.rect.top==12);
    ++player[0x4ec];display(&o,10,10,&item,0,1,0);assert(builds==5);
    ++player[0x8bc];display(&o,10,10,&item,0,1,0);assert(builds==6);
    display(&o,10,10,&item,1,1,0);assert(builds==7);
    display(&o,10,10,nullptr,1,1,0);assert(builds==8);
    display(&o,10,10,nullptr,1,1,0);assert(builds==9);
    auto entry=data+5000;
    std::printf("%u %u %u\n",unsigned(uintptr_t(entry)),unsigned(uintptr_t(&slash)),unsigned(uintptr_t(&ordinary)));
    std::fflush(stdout);
    std::getline(std::cin,hex);
    if(hex.size()>4000 || hex.size()%2) return 4;
    for(size_t i=0;i<hex.size();i+=2) entry[i/2]=static_cast<unsigned char>(std::stoul(hex.substr(i,2),nullptr,16));
    FlushInstructionCache(GetCurrentProcess(),entry,hex.size()/2);
    for(auto text:{"/autoloot","/autoloot on","/autoloot off","autoloot","hello"}) command(entry,text);
    for(auto text:{"/town","/auto","/autolootx","/autoloot/off","/"}) command(entry,text);
    assert(ordinary_calls==5 && slash_calls==5);
    auto metrics_data=static_cast<unsigned char*>(VirtualAlloc(nullptr,16384,MEM_COMMIT|MEM_RESERVE,PAGE_EXECUTE_READWRITE));
    if(!metrics_data) return 5;
    stub_entry=metrics_data+12288;
    std::printf("%u %u %u\n",unsigned(uintptr_t(stub_entry)),unsigned(uintptr_t(metrics_data)),unsigned(uintptr_t(&native_fake)));
    std::fflush(stdout);
    std::getline(std::cin,hex);
    if(hex.size()>8000 || hex.size()%2 || hex.empty()) return 6;
    for(size_t i=0;i<hex.size();i+=2) static_cast<unsigned char*>(stub_entry)[i/2]=static_cast<unsigned char>(std::stoul(hex.substr(i,2),nullptr,16));
    FlushInstructionCache(GetCurrentProcess(),stub_entry,hex.size()/2);
    if(test_text_metrics(metrics_data)) return 7;
    std::puts("PASS: Win32 thiscall stack, per-frame hide/show, cursor movement and screen edges, stat/item invalidation and null item.");
    std::puts("PASS: autoloot forwarding, argument boundary and other native slash commands preserved.");
    std::puts("PASS: text metrics cache: one native call per font/character, exact keys, native fallbacks with intact arguments, failures and busy lock never cached, registers and stack preserved.");
    return 0;
}
