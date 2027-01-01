@echo off
rem First console of the VM. Finds the shared disk, starts the zwin server and runs autorun.cmd when there is one.
set S=
for %%d in (D E F G H I J K) do if exist %%d:\shared.txt set S=%%d:
if "%S%"=="" (
  echo shared disk not found
  goto :eof
)
if exist %S%\zwin\zwin.exe (
  if not exist C:\zwin mkdir C:\zwin
  copy /y %S%\zwin\*.* C:\zwin\ >nul
  netsh advfirewall firewall delete rule name=zwin >nul
  netsh advfirewall firewall add rule name=zwin dir=in action=allow protocol=tcp localport=7777 >nul
  start "zwin serve" /min C:\zwin\zwin.exe serve --token-file C:\zwin\token
)
%S%
if exist %S%\autorun.cmd call %S%\autorun.cmd
