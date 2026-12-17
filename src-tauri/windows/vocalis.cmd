@echo off
rem Vocalis command line. Waits for the answer and prints it; "vocalis help" lists the commands.
"%~dp0vocalis.exe" %*
exit /b %errorlevel%
