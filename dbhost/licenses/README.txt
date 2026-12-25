Cypher의 DB 항목이 쓰는 다른 곳의 소프트웨어
==============================================

이 폴더(cypher-db)에는 Cypher가 Oracle·MySQL·SQLite에 접속할 때 쓰는 실행 환경과 JDBC 드라이버가 들어 있습니다.
모두 고치지 않은 원본이며, 저마다의 라이선스를 따릅니다. Cypher 자체의 라이선스(MIT)와는 별개입니다.

1. Eclipse Temurin (OpenJDK) — runtime 폴더
   GNU General Public License, version 2, with the Classpath Exception.
   라이선스와 고지는 runtime\legal 폴더에 모듈별로 들어 있습니다.
   https://adoptium.net/

2. Oracle JDBC 드라이버 (ojdbc*.jar, orai18n.jar) — drivers\oracle 폴더
   Oracle Free Use Terms and Conditions (FUTC).
   전문: oracle-free-use-terms.txt
   https://www.oracle.com/downloads/licenses/oracle-free-license.html

3. MySQL Connector/J (mysql-connector-*.jar) — drivers\mysql 폴더
   GNU General Public License, version 2, with the Universal FOSS Exception
   (5.1은 MySQL FOSS License Exception).
   전문: 이 폴더의 mysql-connector-*-LICENSE.txt, mysql-connector-java-5.1-COPYING.txt,
   mysql-connector-java-5.1-README.txt
   소스: https://github.com/mysql/mysql-connector-j

4. SQLite JDBC 드라이버 (sqlite-jdbc-*.jar, native\sqlitejdbc.dll) — drivers\sqlite 폴더
   Apache License, Version 2.0. 일부는 zentus sqlitejdbc의 BSD 계열 라이선스를 따릅니다.
   sqlitejdbc.dll 안의 SQLite 자체는 퍼블릭 도메인입니다.
   전문: 이 폴더의 sqlite-jdbc-*-LICENSE.txt, sqlite-jdbc-*-LICENSE-zentus.txt
   소스: https://github.com/xerial/sqlite-jdbc
   (sqlitejdbc.dll은 sqlite-jdbc-*-natives-windows.jar에서 고치지 않고 꺼낸 것입니다.)

드라이버 파일은 Maven Central(https://repo1.maven.org/maven2/)에서 받은 그대로이고,
받은 파일의 SHA-256은 Cypher 저장소의 dbhost/drivers.json에 적혀 있습니다.

Third-party software in this folder is redistributed unmodified under the licenses named above.
