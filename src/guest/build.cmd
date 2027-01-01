@echo off
rem Runs in the setup VM: adds the packages on this disk to the offline Windows on the target disk and makes it start
rem vmstart.cmd. The result goes to the serial port, details to log.txt.
set W=%~d0
if exist %W%\started.txt goto :eof
echo started> %W%\started.txt
>COM1 echo ZWIN-BEGIN
set T=
for %%d in (D E F G H I J K) do if exist %%d:\Windows\System32\ntoskrnl.exe set T=%%d:
set RESULT=0
call :run > %W%\log.txt 2>&1
>COM1 echo ZWIN-RESULT=%RESULT%;
shutdown /s /t 0 /f
goto :eof

:run
echo W=%W% T=%T%
if "%T%"=="" (
  set RESULT=no-target
  goto :eof
)
mkdir %T%\scr
%W%\DISM\dism.exe /Image:%T%\ /ScratchDir:%T%\scr /LogPath:%W%\dism.log /Add-Package /PackagePath:%W%\neutral /PackagePath:%W%\lang
set RESULT=%ERRORLEVEL%
if "%RESULT%"=="3010" set RESULT=0
rmdir /s /q %T%\scr
if not "%RESULT%"=="0" goto :eof
copy /y %W%\vmstart.cmd %T%\vmstart.cmd || set RESULT=copy
reg load HKLM\ZWIN %T%\Windows\System32\config\SOFTWARE || set RESULT=reg-load
reg add "HKLM\ZWIN\Microsoft\Windows NT\CurrentVersion\Winlogon" /v Shell /d "cmd.exe /k C:\vmstart.cmd" /f || set RESULT=reg-add
reg unload HKLM\ZWIN || set RESULT=reg-unload
goto :eof
