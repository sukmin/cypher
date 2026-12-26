Cypher의 로컬 LLM 항목이 쓰는 다른 곳의 소프트웨어
================================================

모두 고치지 않은 원본이며, 저마다의 라이선스를 따릅니다. Cypher 자체의 라이선스(MIT)와는 별개입니다.

1. llama.cpp (cypher-llm 폴더: llama-server.exe와 그 라이브러리)
   MIT License. 전문: llama.cpp-LICENSE.txt
   https://github.com/ggml-org/llama.cpp

   그 안에 든 것: nlohmann/json(MIT), cpp-httplib(MIT), xxHash(BSD 2-Clause), Shaderc·SPIRV-Tools(Apache-2.0 등),
   Wuffs(Apache-2.0 또는 MIT). 전문: llama.cpp-third-party.txt
   miniaudio와 subprocess.h는 퍼블릭 도메인(또는 MIT-0)입니다.

2. LLVM OpenMP 런타임 (cypher-llm 폴더의 libomp.dll)
   Apache License, Version 2.0, with LLVM Exceptions. 전문: LICENSE-LLVM-OpenMP
   https://openmp.llvm.org/

모델은 Cypher에 들어 있지 않습니다. 모델 목록의 [받기]로 받는 모델의 라이선스는 허깅페이스의 해당 페이지를 따릅니다.
