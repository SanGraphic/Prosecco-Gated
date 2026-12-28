@echo off
rem Opens the launcher with the new engine changes of this test version switched off.
rem It only works when no Prosecco launcher is open yet.
cd /d "%~dp0"
set "LARP_TITLE_PRIORITY_MAX=auto"
set "PROSECCO_TITLE_PRIORITIES=0"
set "PROSECCO_TITLE_MASKS=1"
set "PROSECCO_RESIDENCY_FED_HEAP=0"
set "PROSECCO_FRAMEGEN_WAIT=0"
set "PROSECCO_JOINED_READS=0"
set "LARP_INSTANCE_LIST_GUARD=0"
set "LARP_RR_HOLD_FRAMES=0"
set "LARP_RR_MENU_PLAIN=0"
start "" "%~dp0Prosecco-Launcher.exe"
