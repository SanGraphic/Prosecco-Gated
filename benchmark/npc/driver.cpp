// Prosecco scripted spectator benchmark. ViceHook SDK 0.31.0, Ethan Aldrich.
// NativeDB wrappers via ViceHook (ScriptHook VI, CC BY 4.0).
// Model identifiers from menu/spawnlist.h. Traffic style per docs/DRIVING.md.
#define NOMINMAX
#include "natives.h"
#include <cmath>
#include <algorithm>
static float hurry(float pace){return std::min(25.f,pace+std::max(0.f,pace-13.f)*0.5f);}
struct Order { int op; Vector3 goal; float pace; ULONGLONG at; };
static SRWLOCK guard=SRWLOCK_INIT;
static Order current{};
static Vector3 carPos{};
static float carYaw=0;
static int state=0;
static Order readOrder(){AcquireSRWLockShared(&guard);auto o=current;ReleaseSRWLockShared(&guard);return o;}
static void publish(int code,Vector3 p={},float yaw=0){
 AcquireSRWLockExclusive(&guard);state=code;carPos=p;carYaw=yaw;ReleaseSRWLockExclusive(&guard);
}
// No native calls from this callback. Exchange a single sample with the script fiber.
extern "C" __declspec(dllexport) int Spectate623(int op,float x,float y,float z,float speed,float* out){
 AcquireSRWLockExclusive(&guard);
 current={op,{x,y,z,0},speed,GetTickCount64()};
 out[0]=carPos.x;out[1]=carPos.y;out[2]=carPos.z;out[3]=carYaw;
 int v=state;
 ReleaseSRWLockExclusive(&guard);
 return v;
}
static bool exists(Entity e){return e.valid()&&ENTITY::DOES_ENTITY_EXIST(e);}
static bool seated(Ped driver,Vehicle car){
 return exists(driver)&&exists(car)&&VEHICLE::GET_PED_IN_VEHICLE_SEAT(car,-1)==driver;
}
static int section(Order start){
 // Never query, seat or move the player or any existing vehicle.
 Vehicle car{}; Ped driver{};
 auto pos=start.goal;pos.z+=0.3f;
 if(!spawnVehicle(0x17E47FD641C94862ull,pos,start.pace,&car)||!exists(car))return -2;
 ENTITY::FREEZE_ENTITY_POSITION(car,true);
 ENTITY::SET_ENTITY_HEADING(car,start.pace);
 pos.x+=3;
 const uint64_t models[]={0xB46A7A512AEC747Bull,0x22EAC394B6342FA6ull};
 if(!spawnPed(models[GetTickCount64()%2],pos,0,&driver)||!exists(driver))return -3;
 if(!exists(car)||!VEHICLE::IS_VEHICLE_SEAT_FREE(car,-1)||readOrder().op!=1)return -4;
 PED::SET_BLOCKING_OF_NON_TEMPORARY_EVENTS(driver,true);
 PED::SET_PED_INTO_VEHICLE(driver,car,-1);
 for(int i=0;i<60&&!seated(driver,car);i++)WAIT(0);
 if(!seated(driver,car))return -5;
 ENTITY::FREEZE_ENTITY_POSITION(car,false);
 Vector3 last{};bool issued=false;
 for(;;){
  WAIT(0);
  auto o=readOrder();
  if(!seated(driver,car)||GetTickCount64()-o.at>5000)return -7;
  if(o.op==3){ENTITY::FREEZE_ENTITY_POSITION(car,true);return 2;}
  publish(1,ENTITY::GET_ENTITY_COORDS(car,false),ENTITY::GET_ENTITY_HEADING(car));
  if(o.op==4){
   // Replay only our spawned car. Ambient traffic is independent of the recording.
   if(!issued){
    ENTITY::FREEZE_ENTITY_POSITION(car,true);
    ENTITY::SET_ENTITY_COLLISION(car,false,false,false);
    issued=true;
   }
   ENTITY::SET_ENTITY_COORDS_NO_OFFSET(car,o.goal,true,true,false,0.f);
   ENTITY::SET_ENTITY_HEADING(car,o.pace);
   continue;
  }
  if(o.op!=2)continue;
  if(issued&&last.x==o.goal.x&&last.y==o.goal.y&&last.z==o.goal.z)continue;
  TASK::TASK_VEHICLE_DRIVE_TO_COORD(driver,car,o.goal,hurry(o.pace),0,ENTITY::GET_ENTITY_MODEL(car),0x104087,3.0f,1.0f);
  last=o.goal;issued=true;
 }
}
static void run(){
 for(;;){
  while(readOrder().op!=1)WAIT(0);
  int result=section(readOrder());
  publish(result);
  if(result<0)for(;;)WAIT(1000);
  while(readOrder().op==3)WAIT(0);
  publish(0);
 }
}
BOOL WINAPI DllMain(HMODULE m,DWORD why,LPVOID){
 if(why==DLL_PROCESS_ATTACH)scriptRegister(m,run);
 if(why==DLL_PROCESS_DETACH)scriptUnregister(m);
 return TRUE;
}
