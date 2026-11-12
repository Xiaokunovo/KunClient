@echo off
cd /d E:\flashtool\build-dl
call E:\msys64\mingw64\bin\ninja.exe KunClient
echo ERRORLEVEL=%ERRORLEVEL%
if %ERRORLEVEL% equ 0 (
    echo BUILD_SUCCESS
) else (
    echo BUILD_FAILED
)