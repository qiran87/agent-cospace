import hashlib,json,urllib.request,urllib.error,uuid,sys,subprocess,time
from concurrent.futures import ThreadPoolExecutor
from threading import Barrier
from pathlib import Path
# Run only against a freshly initialized local development instance.
BASE=sys.argv[1].rstrip('/')+'/api/v1'
admin_password_file=Path(sys.argv[2])
safety_root=Path(sys.argv[3])
def req(method,path,body=None,token=None,expect=(200,)):
    headers={}
    if token: headers['Authorization']='Bearer '+token
    if isinstance(body,(dict,list)):
        body=json.dumps(body).encode();headers['Content-Type']='application/json'
    request=urllib.request.Request(BASE+path,data=body,headers=headers,method=method)
    try:
        with urllib.request.urlopen(request,timeout=8) as r: status=r.status;data=r.read()
    except urllib.error.HTTPError as e:status=e.code;data=e.read()
    assert status in expect,(method,path,status,data[:500])
    if '/objects/' in path:return status,data
    try:return status,json.loads(data)
    except ValueError:return status,data
def login(name,password,device=None):
    return req('POST','/auth/login',{'username':name,'password':password,'device_id':device})[1]['access_token']
def heartbeat(age_ms=0):
    return {'sent_at_ms':int(time.time()*1000)-age_ms}
def setup(name,initial):
    tok=login(name,initial)
    pw='New-password-2026-'+name
    req('POST','/auth/change-password',{'current_password':initial,'new_password':pw},tok,(204,))
    tok=login(name,pw)
    dev=req('POST','/devices',{'label':'test-'+name},tok)[1]['device_id']
    return login(name,pw,dev)
info=req('GET','/info')[1]
assert info['protocol_min']==0 and info['protocol_max']==0 and info['development_only']
assert {'project_sharing_v1','immutable_revisions_v1','publication_withdrawal_v1'} <= set(info['capabilities'])
admin=setup('admin',admin_password_file.read_text().strip())
admin_device=req('GET','/devices',token=admin)[1][0]['id']
admin_password='New-password-2026-admin'
admin_session=req('POST','/auth/login',{'username':'admin','password':admin_password,'device_id':admin_device})[1]
rotated=req('POST','/auth/refresh',{'refresh_token':admin_session['refresh_token']})[1]
req('GET','/projects',token=admin_session['access_token'],expect=(401,))
req('POST','/auth/refresh',{'refresh_token':admin_session['refresh_token']},expect=(401,))
admin=rotated['access_token']
assert req('GET','/auth/me',token=admin)[1]['company_role']=='admin'
assert req('GET','/admin/presence',token=admin)[1]['online_devices']==0
req('POST','/devices/heartbeat',heartbeat(181000),admin,(409,))
assert req('GET','/admin/presence',token=admin)[1]['online_devices']==0
req('POST','/devices/heartbeat',heartbeat(),admin,(204,))
req('POST','/presence',heartbeat(),admin,(204,))
presence=req('GET','/admin/presence',token=admin)[1]
assert presence['online_devices']==1 and presence['registered_devices']==1 and presence['enabled_accounts']==1
assert req('GET','/admin/devices',token=admin)[1]['devices']==presence['devices']
if len(sys.argv)>5:
    container,db_password=sys.argv[4:6]
    expired=subprocess.run(['docker','exec','-e','PGPASSWORD='+db_password,
        container,'psql','-U','agent_cospace','-d','agent_cospace_dev',
        '-v','ON_ERROR_STOP=1','-c',
        "UPDATE devices SET last_heartbeat_at=now()-interval '181 seconds' WHERE id='"+admin_device+"'"],
        capture_output=True,text=True)
    assert expired.returncode==0,expired.stderr
    assert req('GET','/admin/presence',token=admin)[1]['online_devices']==0
    req('POST','/devices/heartbeat',heartbeat(181000),admin,(409,))
    assert req('GET','/admin/presence',token=admin)[1]['online_devices']==0
    req('POST','/devices/heartbeat',heartbeat(),admin,(204,))
    assert req('GET','/admin/presence',token=admin)[1]['online_devices']==1
project=req('POST','/projects',{'name':'Readback Test'},admin,(201,))[1]['id']
initial_sync=req('GET','/sync/pull',token=admin)[1]
assert initial_sync['resync_required'] and initial_sync['reason']=='initial_snapshot'
admin_cursor=initial_sync['next_cursor']
assert req('GET',f'/sync/pull?cursor={admin_cursor}',token=admin)[1]['events']==[]
binding=req('POST','/bindings',{'project_id':project},admin,(201,))[1]
binding_status=req('GET',f"/bindings/{binding['id']}",token=admin)[1]
assert binding_status=={'id':binding['id'],'project_id':project,
                       'generation':binding['generation'],'state':'active',
                       'project_archived':False}
source='codex:fixture:session1'
upload=req('POST','/uploads',{'binding_id':binding['id'],'generation':binding['generation'],'source_key':source},admin,(201,))[1]['id']
raw=b'{"messages":[{"role":"user","text":"hello"},{"role":"assistant","text":"hi"}]}'
hash=hashlib.sha256(raw).hexdigest()
req('PUT',f'/uploads/{upload}/objects/{hash}',raw,admin,(201,200))
manifest={'version':1,'archive_session_id':'archive-fixture','source_revision_id':'rev-1','parser_version':'fixture-1','raw':{'sha256':hash,'size_bytes':len(raw),'chunks':[hash]},'parsed':{'sha256':hash,'size_bytes':len(raw),'chunks':[hash]}}
body={'upload_id':upload,'event_id':str(uuid.uuid4()),'source_revision_id':'rev-1','source_seq':1,'title':'test conversation','object_hashes':[hash],'manifest':manifest}
bad_manifest={**manifest,'parsed':{**manifest['parsed'],'sha256':'0'*64}}
req('POST','/publications/commit',{**body,'event_id':str(uuid.uuid4()),'manifest':bad_manifest},admin,(409,))
assert req('GET',f'/projects/{project}/publications',token=admin)[1]==[]
with ThreadPoolExecutor(max_workers=2) as pool:
    commits=list(pool.map(lambda _:req('POST','/publications/commit',body,admin,(200,201)),range(2)))
assert sorted(status for status,_ in commits)==[200,201],commits
pub=commits[0][1]['publication_id']
assert commits[1][1]['publication_id']==pub
req('POST','/publications/commit',{**body,'title':'different content with reused event ID'},admin,(409,))
assert req('GET',f"/events/{body['event_id']}/receipt",token=admin)[1]==commits[0][1]
req('GET',f"/events/{uuid.uuid4()}/receipt",token=admin,expect=(404,))
req('GET','/events/not-a-uuid/receipt',token=admin,expect=(400,))
changed=req('GET',f'/sync/pull?cursor={admin_cursor}',token=admin)[1]
assert not changed['resync_required'] and len(changed['events'])==1, changed
assert changed['events'][0]['project_id']==project and changed['events'][0]['publication_id']==pub
assert changed['events'][0]['kind']=='publication_committed'
admin_cursor=changed['next_cursor']
if len(sys.argv)>5:
    container,db_password=sys.argv[4:6]
    admin_cursor=str(uuid.UUID(admin_cursor))
    expired=subprocess.run([
        'docker','exec','-e','PGPASSWORD='+db_password,container,'psql',
        '-U','agent_cospace','-d','agent_cospace_dev','-v','ON_ERROR_STOP=1',
        '-c',"UPDATE sync_cursors SET issued_at=now()-interval '91 days' WHERE id='"+admin_cursor+"'",
    ],capture_output=True,text=True)
    assert expired.returncode==0,expired.stderr
    expired_pull=req('GET',f'/sync/pull?cursor={admin_cursor}',token=admin)[1]
    assert expired_pull['resync_required'] and expired_pull['reason']=='cursor_expired'
    admin_cursor=expired_pull['next_cursor']
assert any(x['id']==pub for x in req('GET',f'/projects/{project}/publications',token=admin)[1])
assert req('GET',f'/publications/{pub}',token=admin)[1]['object_hashes']==[hash]
assert req('GET',f'/publications/{pub}',token=admin)[1]['manifest']==manifest
assert req('GET',f'/publications/{pub}/objects/{hash}',token=admin)[1]==raw
revision_upload=req('POST','/uploads',{'binding_id':binding['id'],'generation':binding['generation'],'source_key':source},admin,(201,))[1]['id']
req('PUT',f'/uploads/{revision_upload}/objects/{hash}',raw,admin,(201,200))
revision_body={**body,'upload_id':revision_upload,'event_id':str(uuid.uuid4()),'source_revision_id':'rev-2','source_seq':2,'manifest':{**manifest,'source_revision_id':'rev-2'}}
revision_commit=req('POST','/publications/commit',revision_body,admin,(201,))[1]
assert revision_commit['publication_id']==pub
assert req('GET',f"/events/{revision_body['event_id']}/receipt",token=admin)[1]==revision_commit
revisions=req('GET',f'/publications/{pub}/revisions?limit=1&offset=0',token=admin)[1]
assert len(revisions)==1 and revisions[0]['revision_id']==revision_commit['revision_id']
assert revisions[0]['manifest']==revision_body['manifest'] and revisions[0]['object_hashes']==[hash]
older=req('GET',f'/publications/{pub}/revisions?limit=1&offset=1',token=admin)[1]
assert len(older)==1 and older[0]['revision_id']==commits[0][1]['revision_id']
assert req('GET',f'/publications/{pub}/revisions?limit=1&offset=2',token=admin)[1]==[]
req('GET',f'/publications/{pub}/revisions?offset=-1',token=admin,expect=(400,))
# Two independent events racing for the same source sequence must leave one
# durable revision and a receipt only for the winning event.
sequence_project=req('POST','/projects',{'name':'Sequence Conflict Test'},admin,(201,))[1]['id']
sequence_binding=req('POST','/bindings',{'project_id':sequence_project},admin,(201,))[1]
sequence_source='codex:sequence-race'
sequence_bodies=[]
for label in ('A','B'):
    sequence_upload=req('POST','/uploads',{'binding_id':sequence_binding['id'],
        'generation':sequence_binding['generation'],'source_key':sequence_source},admin,(201,))[1]['id']
    req('PUT',f'/uploads/{sequence_upload}/objects/{hash}',raw,admin,(201,200))
    sequence_bodies.append({**body,'upload_id':sequence_upload,'event_id':str(uuid.uuid4()),
        'source_revision_id':'race-'+label,'source_seq':1,
        'manifest':{**manifest,'source_revision_id':'race-'+label}})
start_sequence=Barrier(2)
def commit_sequence(candidate):
    start_sequence.wait(timeout=5)
    return req('POST','/publications/commit',candidate,admin,(201,409))
with ThreadPoolExecutor(max_workers=2) as pool:
    sequence_outcomes=list(pool.map(commit_sequence,sequence_bodies))
assert sorted(status for status,_ in sequence_outcomes)==[201,409],sequence_outcomes
winner=next(index for index,(status,_) in enumerate(sequence_outcomes) if status==201)
loser=1-winner
sequence_publication=sequence_outcomes[winner][1]['publication_id']
assert sequence_outcomes[loser][1]['code']=='revision_conflict'
assert req('GET',f"/events/{sequence_bodies[winner]['event_id']}/receipt",token=admin)[1]==sequence_outcomes[winner][1]
req('GET',f"/events/{sequence_bodies[loser]['event_id']}/receipt",token=admin,expect=(404,))
assert len(req('GET',f'/publications/{sequence_publication}/revisions',token=admin)[1])==1
assert len(req('GET',f'/projects/{sequence_project}/publications',token=admin)[1])==1
# Older sequence 2 can arrive after sequence 3. Its own staging data remains
# available locally to the sender, while the server's current revision stays 3.
late_bodies=[]
for seq in (2,3):
    late_upload=req('POST','/uploads',{'binding_id':sequence_binding['id'],
        'generation':sequence_binding['generation'],'source_key':sequence_source},admin,(201,))[1]['id']
    req('PUT',f'/uploads/{late_upload}/objects/{hash}',raw,admin,(201,200))
    late_bodies.append({**body,'upload_id':late_upload,'event_id':str(uuid.uuid4()),
        'source_revision_id':f'late-{seq}','source_seq':seq,
        'manifest':{**manifest,'source_revision_id':f'late-{seq}'}})
start_late=Barrier(2)
def commit_late(candidate):
    start_late.wait(timeout=5)
    return req('POST','/publications/commit',candidate,admin,(201,409))
with ThreadPoolExecutor(max_workers=2) as pool:
    late_outcomes=list(pool.map(commit_late,late_bodies))
assert late_outcomes[1][0]==201,late_outcomes
assert late_outcomes[0][0] in (201,409),late_outcomes
assert req('GET',f'/publications/{sequence_publication}',token=admin)[1]['manifest']['source_revision_id']=='late-3'
sequence_revisions=req('GET',f'/publications/{sequence_publication}/revisions',token=admin)[1]
assert [item['source_seq'] for item in sequence_revisions]==(
    [3,2,1] if late_outcomes[0][0]==201 else [3,1]),sequence_revisions
if late_outcomes[0][0]==409:
    assert late_outcomes[0][1]['code']=='revision_conflict'
    req('GET',f"/events/{late_bodies[0]['event_id']}/receipt",token=admin,expect=(404,))
reader=req('POST','/admin/users',{'username':'reader'},admin,(201,))[1]
outsider=req('POST','/admin/users',{'username':'outsider'},admin,(201,))[1]
reader_token=setup('reader',reader['initial_password'])
users=req('GET','/admin/users?limit=1&offset=0',token=admin)[1]
assert len(users)==1 and users[0]['username']=='admin'
assert any(user['username']=='reader' and user['enabled'] for user in req('GET','/admin/users',token=admin)[1])
req('GET','/admin/users?offset=-1',token=admin,expect=(400,))
req('GET','/admin/users',token=reader_token,expect=(403,))
req('GET','/admin/devices',token=reader_token,expect=(403,))
reader_initial=req('GET','/sync/pull',token=reader_token)[1]
assert reader_initial['resync_required'] and reader_initial['reason']=='initial_snapshot'
reader_cursor=reader_initial['next_cursor']
assert req('GET','/auth/me',token=reader_token)[1]['company_role']=='user'
outsider_token=setup('outsider',outsider['initial_password'])
req('GET',f"/bindings/{binding['id']}",token=reader_token,expect=(403,))
req('GET',f"/bindings/{binding['id']}",token=outsider_token,expect=(403,))
second_admin_registration=login('admin',admin_password)
second_admin_device=req('POST','/devices',{'label':'other-admin-device'},
                        second_admin_registration)[1]['device_id']
second_admin_token=login('admin',admin_password,second_admin_device)
req('GET',f"/bindings/{binding['id']}",token=second_admin_token,expect=(403,))
req('GET','/bindings/not-a-uuid',token=admin,expect=(400,))
outsider_cursor=req('GET','/sync/pull',token=outsider_token)[1]['next_cursor']
assert req('GET',f'/sync/pull?cursor={outsider_cursor}',token=outsider_token)[1]['events']==[]
req('POST',f"/admin/users/{reader['id']}/reset-password",
    {'operation_id':str(uuid.uuid4())},reader_token,(403,))
reader_device=req('GET','/devices',token=reader_token)[1][0]['id']
reader_session=req('POST','/auth/login',{'username':'reader','password':'New-password-2026-reader','device_id':reader_device})[1]
req('GET','/admin/presence',token=reader_token,expect=(403,))
req('POST','/devices/heartbeat',heartbeat(),reader_token,(204,))
assert req('GET','/admin/presence',token=admin)[1]['online_devices']==2
req('GET',f'/publications/{pub}',token=outsider_token,expect=(404,))
req('GET',f'/publications/{pub}/revisions',token=outsider_token,expect=(404,))
req('GET',f"/events/{body['event_id']}/receipt",token=outsider_token,expect=(404,))
req('GET',f'/publications/{pub}/objects/{hash}',token=outsider_token,expect=(404,))
req('POST',f'/projects/{project}/members',{'username':'reader','role':'viewer'},admin,(201,))
reader_scope=req('GET',f'/sync/pull?cursor={reader_cursor}',token=reader_token)[1]
assert reader_scope['resync_required'] and reader_scope['reason']=='visible_scope_changed'
assert any(item['id']==project for item in req('GET','/projects',token=reader_token)[1])
assert any(item['id']==pub for item in req('GET',f'/projects/{project}/publications',token=reader_token)[1])
reader_cursor=reader_scope['next_cursor']
assert req('GET',f'/publications/{pub}',token=reader_token)[1]['id']==pub
assert len(req('GET',f'/publications/{pub}/revisions',token=reader_token)[1])==2
req('GET',f"/events/{body['event_id']}/receipt",token=reader_token,expect=(404,))
assert req('GET',f'/publications/{pub}/objects/{hash}',token=reader_token)[1]==raw
assert req('GET',f'/search?project_id={project}&q=hello',token=reader_token)[1][0]['publication_id']==pub
assert req('POST','/search',{'project_id':project,'q':'hello','limit':10},reader_token)[1][0]['publication_id']==pub
assert req('GET',f'/search?project_id={project}&q=hello',token=outsider_token)[1]==[]
assert req('POST','/search',{'project_id':project,'q':'hello'},outsider_token)[1]==[]
req('POST','/bindings',{'project_id':project},reader_token,(403,))
req('POST',f'/publications/{pub}/withdraw',{'operation_id':str(uuid.uuid4())},reader_token,(403,))
req('POST','/publications/commit',body,admin,(200,))
req('POST',f'/publications/{pub}/withdraw',{'operation_id':str(uuid.uuid4())},admin,(204,))
withdrawal=req('GET',f'/sync/pull?cursor={reader_cursor}',token=reader_token)[1]
assert not withdrawal['resync_required'] and len(withdrawal['events'])==1
assert withdrawal['events'][0]['kind']=='publication_withdrawn'
assert withdrawal['events'][0]['publication_id']==pub
assert req('GET',f'/sync/pull?cursor={outsider_cursor}',token=outsider_token)[1]['events']==[]
assert req('GET','/sync/pull?cursor=00000000-0000-0000-0000-000000000000',token=reader_token)[1]['resync_required']
reader_id=reader['id']
req('DELETE',f'/projects/{project}/members/{reader_id}',
    {'operation_id':str(uuid.uuid4())},admin,(204,))
req('POST',f'/projects/{project}/members',
    {'username':'reader','role':'viewer'},admin,(201,))
same_scope=req('GET',f"/sync/pull?cursor={withdrawal['next_cursor']}",
               token=reader_token)[1]
assert same_scope['resync_required'] and same_scope['reason']=='visible_scope_changed'
assert req('GET',f'/projects/{project}/publications',token=reader_token)[1]==[]
assert req('GET',f'/search?project_id={project}&q=hello',token=reader_token)[1]==[]
req('GET',f'/publications/{pub}',token=reader_token,expect=(404,))
req('GET',f'/publications/{pub}/revisions',token=reader_token,expect=(404,))
req('GET',f'/publications/{pub}/objects/{hash}',token=reader_token,expect=(404,))
req('POST','/publications/commit',body,admin,(409,))
upload2=req('POST','/uploads',{'binding_id':binding['id'],'generation':binding['generation'],'source_key':source},admin,(201,))[1]['id']
req('PUT',f'/uploads/{upload2}/objects/{hash}',raw,admin,(201,200))
body2={**body,'upload_id':upload2,'event_id':str(uuid.uuid4()),'source_revision_id':'rev-3','source_seq':3,'manifest':{**manifest,'source_revision_id':'rev-3'}}
req('POST','/publications/commit',body2,admin,(409,))
assert (safety_root/'recovery-journal/withdrawals.jsonl').exists()

# A pending upload cannot publish through a removed publishing role or an
# archived project. Reopening either boundary does not revive old bindings.
project2=req('POST','/projects',{'name':'Permission Race Test'},admin,(201,))[1]['id']
members=req('GET',f'/projects/{project2}/members',token=admin)[1]
admin_id=next(m['user_id'] for m in members if m['username']=='admin')
req('PUT',f'/projects/{project2}/members/{admin_id}',{'role':'member','operation_id':str(uuid.uuid4())},admin,(409,))
req('POST',f'/projects/{project2}/members',{'username':'outsider','role':'member'},admin,(201,))
assert any(m['username']=='outsider' for m in req('GET',f'/projects/{project2}/members',token=outsider_token)[1])
req('POST',f'/projects/{project2}/archive',{'operation_id':str(uuid.uuid4())},outsider_token,(403,))
req('PUT',f'/projects/{project2}/members/{admin_id}',{'role':'viewer','operation_id':str(uuid.uuid4())},outsider_token,(403,))
outsider_binding=req('POST','/bindings',{'project_id':project2},outsider_token,(201,))[1]
pending=req('POST','/uploads',{'binding_id':outsider_binding['id'],'generation':outsider_binding['generation'],'source_key':'codex:pending'},outsider_token,(201,))[1]['id']
req('PUT',f'/uploads/{pending}/objects/{hash}',raw,outsider_token,(201,200))
pending_body={**body,'upload_id':pending,'event_id':str(uuid.uuid4()),'source_revision_id':'pending-1','source_seq':1,'manifest':{**manifest,'source_revision_id':'pending-1'}}
outsider_id=next(m['user_id'] for m in req('GET',f'/projects/{project2}/members',token=admin)[1] if m['username']=='outsider')
req('PUT',f'/projects/{project2}/members/{outsider_id}',{'role':'viewer','operation_id':str(uuid.uuid4())},admin,(200,))
req('POST','/publications/commit',pending_body,outsider_token,(403,))
req('PUT',f'/projects/{project2}/members/{outsider_id}',{'role':'member','operation_id':str(uuid.uuid4())},admin,(200,))
req('POST','/publications/commit',pending_body,outsider_token,(403,))
fresh_binding=req('POST','/bindings',{'project_id':project2},outsider_token,(201,))[1]
pending2=req('POST','/uploads',{'binding_id':fresh_binding['id'],'generation':fresh_binding['generation'],'source_key':'codex:pending'},outsider_token,(201,))[1]['id']
req('PUT',f'/uploads/{pending2}/objects/{hash}',raw,outsider_token,(201,200))
pending_body={**pending_body,'upload_id':pending2,'event_id':str(uuid.uuid4())}
req('POST',f'/projects/{project2}/archive',{'operation_id':str(uuid.uuid4())},admin,(200,))
archived_binding=req('GET',f"/bindings/{fresh_binding['id']}",token=outsider_token)[1]
assert archived_binding['state']=='paused' and archived_binding['project_archived']
assert archived_binding['generation']==fresh_binding['generation']+1
req('POST','/publications/commit',pending_body,outsider_token,(403,))
req('POST','/bindings',{'project_id':project2},outsider_token,(403,))
req('POST',f'/projects/{project2}/unarchive',{'operation_id':str(uuid.uuid4())},admin,(200,))
unarchived_binding=req('GET',f"/bindings/{fresh_binding['id']}",token=outsider_token)[1]
assert unarchived_binding['state']=='paused' and not unarchived_binding['project_archived']
assert unarchived_binding['generation']==archived_binding['generation']
req('POST','/publications/commit',pending_body,outsider_token,(403,))
assert req('GET',f'/projects/{project2}/publications',token=outsider_token)[1]==[]
active_binding=req('POST','/bindings',{'project_id':project2},outsider_token,(201,))[1]
active_upload=req('POST','/uploads',{'binding_id':active_binding['id'],'generation':active_binding['generation'],'source_key':'codex:pending'},outsider_token,(201,))[1]['id']
req('PUT',f'/uploads/{active_upload}/objects/{hash}',raw,outsider_token,(201,200))
active_body={**pending_body,'upload_id':active_upload,'event_id':str(uuid.uuid4())}
pub2=req('POST','/publications/commit',active_body,outsider_token,(201,))[1]['publication_id']
req('POST',f'/projects/{project2}/archive',{'operation_id':str(uuid.uuid4())},admin,(200,))
assert req('GET',f'/publications/{pub2}',token=outsider_token)[1]['id']==pub2
req('POST',f'/projects/{project2}/unarchive',{'operation_id':str(uuid.uuid4())},admin,(200,))
req('DELETE',f'/projects/{project2}/members/{admin_id}',{'operation_id':str(uuid.uuid4())},admin,(409,))
req('DELETE',f'/projects/{project2}/members/{outsider_id}',{'operation_id':str(uuid.uuid4())},admin,(204,))
req('GET',f'/publications/{pub2}',token=outsider_token,expect=(404,))
assert req('GET',f'/publications/{pub2}',token=admin)[1]['id']==pub2
project_audit=req('GET',f'/projects/{project2}/audit',token=admin)[1]
assert {'project.create','publication.create','member.add','member.role_change','member.remove','project.archive','project.unarchive'} <= {x['action'] for x in project_audit}
req('GET',f'/projects/{project2}/audit',token=outsider_token,expect=(403,))

# Start a publication commit and a membership removal at the same HTTP
# boundary. Either transaction may win, but no commit may become visible to
# the removed member and a later event must be denied.
race_project=req('POST','/projects',{'name':'Concurrent Reduction Test'},admin,(201,))[1]['id']
req('POST',f'/projects/{race_project}/members',{'username':'outsider','role':'member'},admin,(201,))
race_binding=req('POST','/bindings',{'project_id':race_project},outsider_token,(201,))[1]
race_upload=req('POST','/uploads',{'binding_id':race_binding['id'],'generation':race_binding['generation'],'source_key':'codex:race'},outsider_token,(201,))[1]['id']
req('PUT',f'/uploads/{race_upload}/objects/{hash}',raw,outsider_token,(201,200))
race_body={**body,'upload_id':race_upload,'event_id':str(uuid.uuid4()),'source_revision_id':'race-1','source_seq':1,'manifest':{**manifest,'source_revision_id':'race-1'}}
start=Barrier(2)
def race_commit():
    start.wait(timeout=5)
    return req('POST','/publications/commit',race_body,outsider_token,(201,403,))
def race_remove():
    start.wait(timeout=5)
    return req('DELETE',f'/projects/{race_project}/members/{outsider_id}',{'operation_id':str(uuid.uuid4())},admin,(204,))
with ThreadPoolExecutor(max_workers=2) as pool:
    commit_future=pool.submit(race_commit)
    remove_future=pool.submit(race_remove)
    raced_commit=commit_future.result()
    remove_future.result()
race_publications=req('GET',f'/projects/{race_project}/publications',token=admin)[1]
assert len(race_publications)==(1 if raced_commit[0]==201 else 0)
req('GET',f'/projects/{race_project}/publications',token=outsider_token,expect=(403,))
req('POST','/publications/commit',{**race_body,'event_id':str(uuid.uuid4()),'source_revision_id':'race-2','source_seq':2,'manifest':{**manifest,'source_revision_id':'race-2'}},outsider_token,(403,))

# A company administrator needs an explicit, reasoned grant to enter a project.
other_project=req('POST','/projects',{'name':'Outsider Project'},outsider_token,(201,))[1]['id']
req('GET',f'/projects/{other_project}/publications',token=admin,expect=(403,))
req('GET',f'/projects/{other_project}/audit',token=admin,expect=(403,))
self_auth={'operation_id':str(uuid.uuid4()),'reason':'Company incident review for this project'}
req('POST',f'/admin/projects/{other_project}/self-authorize',{**self_auth,'reason':'short'},admin,(400,))
req('POST',f'/admin/projects/{other_project}/self-authorize',self_auth,admin,(200,))
req('POST',f'/admin/projects/{other_project}/self-authorize',self_auth,admin,(200,))
req('POST',f'/admin/projects/{other_project}/self-authorize',{**self_auth,'reason':'Another incident reason'},admin,(409,))
assert req('GET',f'/projects/{other_project}/publications',token=admin)[1]==[]
assert any(x['action']=='admin.self_authorize' and x['details']['reason']==self_auth['reason'] for x in req('GET',f'/projects/{other_project}/audit',token=admin)[1])

# Disabling an account closes its access and refresh sessions without removing
# the company copy it published. The sole company admin cannot disable itself.
req('POST',f'/admin/users/{admin_id}/state',{'operation_id':str(uuid.uuid4()),'enabled':False},admin,(409,))
outsider_device=req('GET','/devices',token=outsider_token)[1][0]['id']
outsider_refresh=req('POST','/auth/login',{'username':'outsider','password':'New-password-2026-outsider','device_id':outsider_device})[1]['refresh_token']
disable_op=str(uuid.uuid4())
req('POST',f'/admin/users/{outsider_id}/state',{'operation_id':disable_op,'enabled':False},admin,(200,))
req('POST',f'/admin/users/{outsider_id}/state',{'operation_id':disable_op,'enabled':False},admin,(200,))
assert next(user for user in req('GET','/admin/users',token=admin)[1] if user['id']==outsider_id)['enabled'] is False
req('GET','/projects',token=outsider_token,expect=(401,))
req('POST','/auth/refresh',{'refresh_token':outsider_refresh},expect=(401,))
req('POST','/auth/login',{'username':'outsider','password':'New-password-2026-outsider','device_id':outsider_device},expect=(401,))
assert req('GET',f'/publications/{pub2}',token=admin)[1]['id']==pub2
req('POST',f'/admin/users/{outsider_id}/state',{'operation_id':str(uuid.uuid4()),'enabled':True},admin,(200,))
assert next(user for user in req('GET','/admin/users',token=admin)[1] if user['id']==outsider_id)['enabled'] is True
assert req('POST','/auth/login',{'username':'outsider','password':'New-password-2026-outsider','device_id':outsider_device})[0]==200
req('POST',f'/devices/{reader_device}/revoke',token=admin,expect=(204,))
req('POST','/devices/heartbeat',heartbeat(),reader_token,(401,))
req('POST','/auth/refresh',{'refresh_token':reader_session['refresh_token']},expect=(401,))

# Exercise the other reduction paths with already staged content. A reduction
# may win before the commit authenticates, so both 401 and 403 are denials.
racer=req('POST','/admin/users',{'username':'racer'},admin,(201,))[1]
racer_token=setup('racer',racer['initial_password'])
racer_device=req('GET','/devices',token=racer_token)[1][0]['id']
def staged_race(name,source,token):
    race_project=req('POST','/projects',{'name':name},admin,(201,))[1]['id']
    req('POST',f'/projects/{race_project}/members',{'username':'racer','role':'member'},admin,(201,))
    race_binding=req('POST','/bindings',{'project_id':race_project},token,(201,))[1]
    race_upload=req('POST','/uploads',{'binding_id':race_binding['id'],'generation':race_binding['generation'],'source_key':source},token,(201,))[1]['id']
    payload=json.dumps({'messages':[{'role':'user','text':source},{'role':'assistant','text':'hi'}]}).encode()
    payload_hash=hashlib.sha256(payload).hexdigest()
    req('PUT',f'/uploads/{race_upload}/objects/{payload_hash}',payload,token,(201,200))
    revision=str(uuid.uuid4())
    stream={'sha256':payload_hash,'size_bytes':len(payload),'chunks':[payload_hash]}
    race_manifest={**manifest,'source_revision_id':revision,'raw':stream,'parsed':stream}
    race_body={**body,'upload_id':race_upload,'event_id':str(uuid.uuid4()),'source_revision_id':revision,'source_seq':1,'object_hashes':[payload_hash],'manifest':race_manifest}
    return race_project,race_body,payload_hash
def concurrent_reduction(race_body,token,reduction):
    start=Barrier(2)
    def commit_now():
        start.wait(timeout=5)
        return req('POST','/publications/commit',race_body,token,(201,401,403,))
    def reduce_now():
        start.wait(timeout=5)
        return reduction()
    with ThreadPoolExecutor(max_workers=2) as pool:
        commit_future=pool.submit(commit_now)
        reduce_future=pool.submit(reduce_now)
        outcome=commit_future.result()
        reduce_future.result()
    return outcome
member_before_project,member_before_body,member_before_hash=staged_race('Member Before Commit','codex:member-before',racer_token)
req('DELETE',f"/projects/{member_before_project}/members/{racer['id']}",{'operation_id':str(uuid.uuid4())},admin,(204,))
req('POST','/publications/commit',member_before_body,racer_token,(403,))
assert req('GET',f'/projects/{member_before_project}/publications',token=admin)[1]==[]
req('GET',f'/publications/{pub2}/objects/{member_before_hash}',token=admin,expect=(404,))
archive_race,archive_body,_=staged_race('Concurrent Archive Test','codex:archive-race',racer_token)
archive_result=concurrent_reduction(archive_body,racer_token,lambda:req('POST',f'/projects/{archive_race}/archive',{'operation_id':str(uuid.uuid4())},admin,(200,)))
assert len(req('GET',f'/projects/{archive_race}/publications',token=admin)[1])==(1 if archive_result[0]==201 else 0)
req('POST','/publications/commit',{**archive_body,'event_id':str(uuid.uuid4())},racer_token,(403,))
archive_before_project,archive_before_body,archive_before_hash=staged_race('Archive Before Commit','codex:archive-before',racer_token)
req('POST',f'/projects/{archive_before_project}/archive',{'operation_id':str(uuid.uuid4())},admin,(200,))
req('POST','/publications/commit',archive_before_body,racer_token,(403,))
assert req('GET',f'/projects/{archive_before_project}/publications',token=admin)[1]==[]
req('GET',f'/publications/{pub2}/objects/{archive_before_hash}',token=admin,expect=(404,))
device_race,device_body,_=staged_race('Concurrent Device Test','codex:device-race',racer_token)
device_result=concurrent_reduction(device_body,racer_token,lambda:req('POST',f'/devices/{racer_device}/revoke',token=admin,expect=(204,)))
assert len(req('GET',f'/projects/{device_race}/publications',token=admin)[1])==(1 if device_result[0]==201 else 0)
req('POST','/publications/commit',{**device_body,'event_id':str(uuid.uuid4())},racer_token,(401,))
racer_password='New-password-2026-racer'
registration=req('POST','/auth/login',{'username':'racer','password':racer_password})[1]['access_token']
racer_new_device=req('POST','/devices',{'label':'racer-new-device'},registration,(200,))[1]['device_id']
racer_token=login('racer',racer_password,racer_new_device)
account_race,account_body,_=staged_race('Concurrent Account Test','codex:account-race',racer_token)
account_result=concurrent_reduction(account_body,racer_token,lambda:req('POST',f"/admin/users/{racer['id']}/state",{'operation_id':str(uuid.uuid4()),'enabled':False},admin,(200,)))
assert len(req('GET',f'/projects/{account_race}/publications',token=admin)[1])==(1 if account_result[0]==201 else 0)
req('POST','/publications/commit',{**account_body,'event_id':str(uuid.uuid4())},racer_token,(401,))

# Deterministic pre-commit reductions complement the simultaneous cases:
# the uploaded objects remain staged but cannot acquire a publication.
req('POST',f"/admin/users/{racer['id']}/state",{'operation_id':str(uuid.uuid4()),'enabled':True},admin,(200,))
registration=login('racer',racer_password)
device_before=req('POST','/devices',{'label':'precommit-device'},registration)[1]['device_id']
racer_token=login('racer',racer_password,device_before)
device_before_project,device_before_body,device_before_hash=staged_race('Device Before Commit','codex:device-before',racer_token)
req('POST',f'/devices/{device_before}/revoke',token=admin,expect=(204,))
req('POST','/publications/commit',device_before_body,racer_token,(401,))
assert req('GET',f'/projects/{device_before_project}/publications',token=admin)[1]==[]
req('GET',f'/publications/{pub2}/objects/{device_before_hash}',token=admin,expect=(404,))
registration=login('racer',racer_password)
account_before_device=req('POST','/devices',{'label':'precommit-account'},registration)[1]['device_id']
racer_token=login('racer',racer_password,account_before_device)
account_before_project,account_before_body,account_before_hash=staged_race('Account Before Commit','codex:account-before',racer_token)
req('POST',f"/admin/users/{racer['id']}/state",{'operation_id':str(uuid.uuid4()),'enabled':False},admin,(200,))
req('POST','/publications/commit',account_before_body,racer_token,(401,))
assert req('GET',f'/projects/{account_before_project}/publications',token=admin)[1]==[]
req('GET',f'/publications/{pub2}/objects/{account_before_hash}',token=admin,expect=(404,))

# A pause and a commit can both be in flight. Once the pause receipt returns,
# no fresh event may commit through the old binding generation.
pause_project=req('POST','/projects',{'name':'Concurrent Pause Test'},admin,(201,))[1]['id']
pause_binding=req('POST','/bindings',{'project_id':pause_project},admin,(201,))[1]
pause_upload=req('POST','/uploads',{'binding_id':pause_binding['id'],
    'generation':pause_binding['generation'],'source_key':'codex:pause-race'},admin,(201,))[1]['id']
req('PUT',f'/uploads/{pause_upload}/objects/{hash}',raw,admin,(201,200))
pause_body={**body,'upload_id':pause_upload,'event_id':str(uuid.uuid4()),
    'source_revision_id':'pause-1','source_seq':1,
    'manifest':{**manifest,'source_revision_id':'pause-1'}}
pause_operation=str(uuid.uuid4())
pause_barrier=Barrier(2)
def commit_during_pause():
    pause_barrier.wait()
    return req('POST','/publications/commit',pause_body,admin,(201,403,409))
def confirm_pause():
    pause_barrier.wait()
    return req('POST',f"/bindings/{pause_binding['id']}/transition",
        {'operation_id':pause_operation,'expected_generation':1,'target_state':'paused'},admin,(200,))
with ThreadPoolExecutor(max_workers=2) as pool:
    raced_commit=pool.submit(commit_during_pause)
    paused=pool.submit(confirm_pause)
    pause_result=raced_commit.result()
    pause_receipt=paused.result()[1]
assert pause_receipt['state']=='paused' and pause_receipt['generation']==2
pause_publications=req('GET',f'/projects/{pause_project}/publications',token=admin)[1]
assert len(pause_publications)==(1 if pause_result[0]==201 else 0)
req('POST','/publications/commit',{**pause_body,'event_id':str(uuid.uuid4())},admin,(403,409))
if pause_result[0]==201:
    assert req('POST','/publications/commit',pause_body,admin,(200,))[1]==pause_result[1]
req('POST','/uploads',{'binding_id':pause_binding['id'],'generation':1,
    'source_key':'codex:pause-race'},admin,(403,409))

assert req('GET','/admin/presence',token=admin)[1]['online_devices']==1
assert (safety_root/'recovery-journal/access-reductions.jsonl').exists()
if len(sys.argv)>6:
    Path(sys.argv[6]).write_text(json.dumps({
        'publication_id':pub2,'admin_token':admin,
        'reader_token':reader_token,'outsider_token':outsider_token,
        'outsider_device':outsider_device,'object_hash':hash,
        'object_hex':raw.hex(),
    }))
print('SERVER_HTTP_E2E_PASSED')
